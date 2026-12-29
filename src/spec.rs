//! What an environment is made of, as its owner writes it down.
//!
//! ```toml
//! name = "etcd"
//!
//! [[member]]
//! name = "n1"
//! image = "quay.io/coreos/etcd:v3.5.21"
//! memory_mib = 512
//! command = ["etcd", "--name=n1", "--initial-advertise-peer-urls=http://{vip}:2380",
//!            "--initial-cluster=n1=http://{vip:n1}:2380,n2=http://{vip:n2}:2380"]
//! ```
//!
//! `{vip}` is the member's own virtual address and `{vip:NAME}` another member's. Those are the
//! addresses the members use for each other, and the ones that are the same in every fork.

use std::collections::BTreeMap;
use std::net::Ipv4Addr;

use anyhow::{Context, Result, anyhow, bail};
use serde::Deserialize;

pub const DEFAULT_VNET: &str = "10.200.0.0/24";

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Spec {
    pub name: String,
    /// The range the virtual addresses are taken from; it must not be one the cluster's own
    /// networks use.
    #[serde(default = "default_vnet")]
    pub vnet: String,
    #[serde(rename = "member")]
    pub members: Vec<MemberSpec>,
}

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberSpec {
    pub name: String,
    /// The OCI image the member's boot disk is made from.
    pub image: String,
    #[serde(default = "one")]
    pub cpus: u32,
    #[serde(default = "default_memory")]
    pub memory_mib: u64,
    /// In place of the image's own command, when given.
    #[serde(default)]
    pub command: Vec<String>,
    /// In place of the image's own arguments, when given.
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// The directory the command starts in, in place of the image's. virtax does not make an
    /// image's directory when the image names one it does not have, as the etcd image does.
    #[serde(default)]
    pub workdir: Option<String>,
    /// Files put in the member once it has started: where in the member, and which file beside
    /// the environment's file. For a program that is not in the image.
    #[serde(default)]
    pub files: BTreeMap<String, String>,
}

fn default_vnet() -> String {
    DEFAULT_VNET.to_owned()
}

fn one() -> u32 {
    1
}

fn default_memory() -> u64 {
    256
}

impl Spec {
    pub fn read(text: &str) -> Result<Self> {
        let spec: Self = toml::from_str(text).context("reading the environment's file")?;
        spec.addresses()?;
        Ok(spec)
    }

    /// The virtual address of every member, by name: the first usable address of the range for
    /// the first member, and so on.
    pub fn addresses(&self) -> Result<BTreeMap<String, String>> {
        let (network, bits) = self
            .vnet
            .split_once('/')
            .ok_or_else(|| anyhow!("the range {} is not written as ADDRESS/BITS", self.vnet))?;
        let network: Ipv4Addr = network
            .parse()
            .with_context(|| format!("the range {} does not start with an address", self.vnet))?;
        let bits: u32 = bits
            .parse()
            .ok()
            .filter(|bits| (8..=30).contains(bits))
            .ok_or_else(|| anyhow!("the range {} must be between /8 and /30", self.vnet))?;
        let size = 1u32 << (32 - bits);
        let first = u32::from(network);
        if first % size != 0 {
            bail!(
                "the range {} does not start at its first address",
                self.vnet
            );
        }
        if self.members.is_empty() {
            bail!("an environment has at least one member");
        }
        // The first address and the last are left alone, as in any network.
        if self.members.len() > (size - 2) as usize {
            bail!(
                "the range {} has room for {} members, and the environment has {}",
                self.vnet,
                size - 2,
                self.members.len()
            );
        }
        let mut addresses = BTreeMap::new();
        for (member, nth) in self.members.iter().zip(1u32..) {
            let fits = !member.name.is_empty()
                && member.name.len() <= 40
                && member
                    .name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-');
            if !fits {
                bail!(
                    "a member's name is letters, digits and dashes: {:?}",
                    member.name
                );
            }
            let address = Ipv4Addr::from(first + nth).to_string();
            if addresses.insert(member.name.clone(), address).is_some() {
                bail!("two members are named {}", member.name);
            }
        }
        Ok(addresses)
    }

    /// The member's command, arguments and variables with the addresses filled in.
    pub fn filled(&self, member: &MemberSpec) -> Result<MemberSpec> {
        let addresses = self.addresses()?;
        let own = addresses
            .get(&member.name)
            .ok_or_else(|| anyhow!("{} is not a member of {}", member.name, self.name))?;
        let fill = |text: &String| fill(text, own, &addresses);
        let mut filled = member.clone();
        filled.command = member.command.iter().map(fill).collect::<Result<_>>()?;
        filled.args = member.args.iter().map(fill).collect::<Result<_>>()?;
        filled.env = member
            .env
            .iter()
            .map(|(name, value)| Ok((name.clone(), fill(value)?)))
            .collect::<Result<_>>()?;
        Ok(filled)
    }
}

/// Puts addresses where `text` says `{vip}` or `{vip:NAME}`. Any other braces are left as they are.
fn fill(text: &str, own: &str, addresses: &BTreeMap<String, String>) -> Result<String> {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("{vip") {
        out.push_str(&rest[..at]);
        let after = &rest[at + 4..];
        if let Some(after) = after.strip_prefix('}') {
            out.push_str(own);
            rest = after;
        } else if let Some((name, after)) = after.strip_prefix(':').and_then(|a| a.split_once('}'))
        {
            let address = addresses
                .get(name)
                .ok_or_else(|| anyhow!("{{vip:{name}}} names no member of the environment"))?;
            out.push_str(address);
            rest = after;
        } else {
            out.push_str("{vip");
            rest = after;
        }
    }
    out.push_str(rest);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TWO: &str = r#"
        name = "pair"
        [[member]]
        name = "a"
        image = "docker.io/library/alpine:3.21"
        command = ["serve", "--me={vip}", "--peers={vip:a},{vip:b}"]
        [member.env]
        PEER = "http://{vip:b}:80/{id}"
        [[member]]
        name = "b"
        image = "docker.io/library/alpine:3.21"
        memory_mib = 512
    "#;

    #[test]
    fn members_get_the_addresses_of_the_range_in_order() {
        let spec = Spec::read(TWO).unwrap();
        let addresses = spec.addresses().unwrap();
        assert_eq!(addresses["a"], "10.200.0.1");
        assert_eq!(addresses["b"], "10.200.0.2");
        assert_eq!(
            (spec.members[0].memory_mib, spec.members[1].memory_mib),
            (256, 512)
        );
    }

    #[test]
    fn addresses_are_filled_in_and_other_braces_left_alone() {
        let spec = Spec::read(TWO).unwrap();
        let a = spec.filled(&spec.members[0]).unwrap();
        assert_eq!(
            a.command,
            ["serve", "--me=10.200.0.1", "--peers=10.200.0.1,10.200.0.2"]
        );
        assert_eq!(a.env["PEER"], "http://10.200.0.2:80/{id}");
    }

    #[test]
    fn a_member_that_is_not_there_cannot_be_named() {
        let text = TWO.replace("{vip:b}:80", "{vip:c}:80");
        let spec = Spec::read(&text).unwrap();
        let error = spec.filled(&spec.members[0]).unwrap_err().to_string();
        assert!(error.contains("{vip:c}"), "{error}");
    }

    #[test]
    fn a_range_too_small_for_the_members_is_refused() {
        let text =
            format!("vnet = \"10.9.0.0/30\"\n{TWO}\n[[member]]\nname = \"c\"\nimage = \"x\"\n");
        let error = Spec::read(&text).unwrap_err().to_string();
        assert!(error.contains("room for 2"), "{error}");
    }

    #[test]
    fn a_range_that_does_not_start_at_its_first_address_is_refused() {
        let text = format!("vnet = \"10.9.0.7/24\"\n{TWO}");
        assert!(Spec::read(&text).is_err());
    }

    #[test]
    fn two_members_of_one_name_are_refused() {
        let text = TWO.replace("name = \"b\"", "name = \"a\"");
        assert!(
            Spec::read(&text)
                .unwrap_err()
                .to_string()
                .contains("two members")
        );
    }

    #[test]
    fn a_word_the_file_format_does_not_know_is_refused() {
        let text = TWO.replace("memory_mib", "memory");
        assert!(Spec::read(&text).is_err());
    }
}
