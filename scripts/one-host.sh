#!/usr/bin/env bash
# Disposable Ubuntu VM only. Installs system services, DKMS and a test cluster.
# The local state, including the generated operator key, stays outside the checkout.
set -euo pipefail
umask 077
die() { printf '%s\n' "$*" >&2; exit 1; }
[[ $# == 2 && $1 == --disposable ]] || die 'usage: scripts/one-host.sh --disposable NEW-DIRECTORY'
[[ $(id -u) != 0 && $(uname -m) == x86_64 ]] || die 'Run as a sudo-capable user on x86-64.'
sudo -n true
src=$(cd "$(dirname "$0")/.." && pwd)
out=$(realpath -m "$2")
[[ ! -e "$out" ]] || die 'Give an unused output path.'
if ! sudo test ! -e /var/lib/virtax || ! sudo test ! -e /etc/virtax; then
  die 'Use a fresh host.'
fi
# shellcheck source=/dev/null
os=$(. /etc/os-release && echo "$ID-$VERSION_ID")
[[ $os = ubuntu-26.04 ]] || die "Tested on Ubuntu 26.04. Found $os."
kernel=$(uname -r)
dpkg --compare-versions "$kernel" ge 6.17 || die "Kernel $kernel is too old."
echo "$os / $kernel / $(nproc) processors"
sudo python3 - <<'PY'
import fcntl, os
with open('/dev/kvm', 'rb+', buffering=0) as kvm:
    if fcntl.ioctl(kvm, 0xae00) != 12:
        raise SystemExit('unexpected KVM API')
    os.close(fcntl.ioctl(kvm, 0xae01, 0))
    print('KVM created a VM')
PY
awk '/MemTotal/ {print; exit !($2 >= 5000000)}' /proc/meminfo || die 'Need at least 5 GB RAM.'
df -h /var/lib "$HOME"
work=$(mktemp -d "$HOME"/cut-host.XXXXXXXX)
echo "Installer state stays in $work"
cd "$work"
export PATH="$work:$HOME/.cargo/bin:$PATH"
ip=$(ip -j -4 route get 1.1.1.1 | python3 -c 'import json,sys;print(json.load(sys.stdin)[0]["prefsrc"])')
nic=$(ip -j -4 route get 1.1.1.1 | python3 -c 'import json,sys;print(json.load(sys.stdin)[0]["dev"])')
python3 -c 'import ipaddress,sys; a=ipaddress.IPv4Address(sys.argv[1]); sys.exit(not a.is_private or a.is_loopback)' "$ip" ||
  die 'Use a private test subnet, without incoming Internet access.'
user=$(id -un)
export DEBIAN_FRONTEND=noninteractive
sudo apt-get -q -o Acquire::Retries=3 update
sudo env DEBIAN_FRONTEND=noninteractive apt-get -qy install --no-install-recommends \
  ca-certificates curl git openssh-server build-essential pkg-config musl-tools jq podman \
  libssl-dev iptables dkms "linux-headers-$kernel"
sudo systemctl start ssh.socket || sudo systemctl start ssh.service
# A key for this host talking to itself. No cloud key or workflow secret.
mkdir -p "$HOME/.ssh"  # umask 077
ssh-keygen -q -t ed25519 -N '' -f "$work/self"
auth="$HOME/.ssh/authorized_keys"
(printf 'from="%s" ' "$ip"; cat self.pub) >> "$auth"
chmod 600 "$auth"
eval "$(ssh-agent -s)" >/dev/null
ssh-add "$work/self" 2>/dev/null
trap 'ssh-agent -k >/dev/null' EXIT
ssh -o BatchMode=yes -o StrictHostKeyChecking=accept-new "$user@$ip" sudo -n true
if ! command -v rustup >/dev/null; then
  curl -fsSL --retry 3 --proto '=https' https://sh.rustup.rs -o rustup.sh
  sh rustup.sh -y --no-modify-path --profile minimal --default-toolchain none
fi
export RUSTUP_TOOLCHAIN=1.100.1
rustup toolchain install "$RUSTUP_TOOLCHAIN" --profile minimal --target x86_64-unknown-linux-musl
export CARGO_BUILD_TARGET=x86_64-unknown-linux-musl CARGO_TARGET_DIR="$work/target" CARGO_PROFILE_DEV_DEBUG=0
rustc --version
(cd "$src" && cargo test --workspace --locked && python3 -m unittest discover -s tests &&
  bash tests/etcd.sh && cargo build --workspace --locked)
export VX_CUT="$CARGO_TARGET_DIR/$CARGO_BUILD_TARGET/debug/vx-cut"
release=https://github.com/boxd-sh/virtax/releases/download/v0.1.26
curl -fsSL --retry 3 "$release/virtax-install-linux-x86_64" -o virtax-install
curl -fsSL --retry 3 "$release/vx-linux-x86_64.tar.gz" -o vx.tgz
sha256sum -c - <<'EOF'
8a895a834073f318dad1214093788c3305e1012e605f655cf14bce82c554c8c2  virtax-install
565860f1efb518142ae15c1888201f01514f03844a3966995a6276adf291c814  vx.tgz
EOF
chmod +x virtax-install
tar xzf vx.tgz vx
vx version
# A sparse test volume leaves the worker its 20 GiB reserve without preallocating it.
# Check the real backing store too. No deletion of runner tools to free space.
free_gib() { df -B1 --output=avail "$work" | awk 'END {print int($1/1073741824)}'; }
[[ $(free_gib) -ge 9 ]] || die 'Need at least 9 GiB left after the build.'
truncate -s 29G volume.img
mkfs.ext4 -q -F -m 0 -E lazy_itable_init=1,nodiscard volume.img
sudo mkdir /var/lib/virtax
sudo mount -o loop,discard "$work/volume.img" /var/lib/virtax
df -h /var/lib/virtax "$work"
# Docker on a hosted runner may default to dropping forwarded traffic. Limit
# these exceptions to Virtax's machine range, as in the installer warning.
if sudo iptables -S FORWARD | grep -q '^-P FORWARD DROP'; then
  chain=FORWARD
  if sudo iptables -nL DOCKER-USER >/dev/null 2>&1; then chain=DOCKER-USER; fi
  sudo iptables -I "$chain" -s 10.64.0.0/10 -j ACCEPT
  sudo iptables -I "$chain" -d 10.64.0.0/10 -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT
fi
cat >cluster.toml <<EOF
[release]
version = "0.1.26"
[cluster]
ssh = "$user@$ip"
at = "$ip"
name_servers = ["1.1.1.1", "8.8.8.8"]
[[cluster.ranges]]
name = "ports"
use = "ports"
blocks = ["$ip/32"]
only = [{ from = 30000, to = 32767 }]
[[cluster.ranges]]
name = "hosts"
use = "hosts"
blocks = ["$ip/32"]
[cluster.worker]
outside = "$nic"
[[control]]
name = "ctl-0"
[[worker]]
name = "worker-0"
[worker.storage.pools.local]
file = "/var/lib/virtax/pool.img"
size = "7GiB"
[[ingress]]
name = "ingress-0"
addresses = ["$ip"]
EOF
install_cluster() {
  virtax-install up cluster.toml "$@" 2>&1 |
    grep --line-buffered -Eiv 'api[-_ ]?key|password|secret|authorization|token'
}
install_cluster --dry-run
install_cluster
export VIRTAX_API="$ip"
VIRTAX_API_KEY=$(cat .virtax-state/api-key)
export VIRTAX_API_KEY
vx cluster version --json | jq -e '.rules == 14 and .build == "8879778c328afbbf"'
# Reachable only over the host's own network stack. Virtax requires a
# registry entry for private addresses even when the registry is anonymous.
registry="$ip:5000"
image="$registry/cut-guest:local"
sudo iptables -I INPUT ! -i lo -d "$ip" -p tcp --dport 5000 -j REJECT
sudo podman run --network host -d --name cut-registry -e "REGISTRY_HTTP_ADDR=$registry" docker.io/library/registry:2
curl --retry 8 --retry-connrefused -fsS "http://$registry/v2/"
mkdir image
cp "$src/guestd/Containerfile" image/
cp "$CARGO_TARGET_DIR/$CARGO_BUILD_TARGET/debug/cut-guest" image/
strip image/cut-guest
sudo podman build --network host -t "$image" image
sudo podman push --tls-verify=false "$image"
head -c 36 /dev/urandom | base64 | vx registry-credential create "$registry" --username cut --password-stdin >/dev/null
cat >>cluster.toml <<EOF
[[cluster.guest_services]]
name = "cut"
image = "$image"
command = ["/bin/cut-guest"]
hooks = ["after-start-from-point"]
EOF
install_cluster
vx node list
vx cluster pool
# Limit the proof, stop on backing-space pressure, and save only nonsecret output.
timeout 18m "$src/scripts/prove.sh" "$out" &
test_pid=$!
while kill -0 "$test_pid" 2>/dev/null; do
  if [[ $(free_gib) -lt 2 ]]; then
    kill -TERM "$test_pid" 2>/dev/null || true
    wait "$test_pid" || true
    die 'Less than 2 GiB of backing space left.'
  fi
  sleep 2
done
wait "$test_pid"
vx machine list --json | jq -e '.machines == []'
vx point list --json | jq -e '.points == []'
df -h /var/lib/virtax "$work"
echo 'Proof complete. Discard the test VM.'
