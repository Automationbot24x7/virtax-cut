use super::engine::{Engine, MAX_PACKETS};
use cut_proto::channel::{ipv6, verify};
use cut_proto::member::{FenceRequest, HoldAnswer};
use std::{collections::BTreeMap, net::Ipv4Addr};

const A: Ipv4Addr = Ipv4Addr::new(10, 200, 0, 1);
const B: Ipv4Addr = Ipv4Addr::new(10, 200, 0, 2);
const OWNER: &str = "aa4434411753321333eebc1a000010ae";
fn real(n: u8, ip: Ipv4Addr) -> Ipv4Addr {
    Ipv4Addr::new(10, 7, n, ip.octets()[3])
}
fn route(n: u8, ip: Ipv4Addr) -> BTreeMap<Ipv4Addr, Ipv4Addr> {
    [(ip, real(n, ip))].into()
}
fn pair() -> (Engine, Engine) {
    let mut a = Engine::new(A, 1, &route(1, B)).unwrap();
    let mut b = Engine::new(B, 1, &route(1, A)).unwrap();
    a.open().unwrap();
    b.open().unwrap();
    (a, b)
}
fn ip(i: u8) -> Vec<u8> {
    let mut packet;
    if i.is_multiple_of(2) {
        packet = vec![0; 40];
        packet[0] = 0x60;
        packet[5] = 1;
        packet[8..24].copy_from_slice(&ipv6(A).octets());
        packet[24..40].copy_from_slice(&ipv6(B).octets());
    } else {
        packet = vec![0; 20];
        packet[0] = 0x45;
        packet[3] = 21;
        packet[12..16].copy_from_slice(&A.octets());
        packet[16..20].copy_from_slice(&B.octets());
    }
    packet.push(i);
    packet
}
fn fly(e: &mut Engine, dest: Ipv4Addr) -> Vec<Vec<u8>> {
    let mut frames = Vec::new();
    e.flush(|d, bytes| {
        assert_eq!(d, dest);
        frames.push(bytes.to_vec());
        true
    });
    frames
}
fn fence(remote: HoldAnswer) -> FenceRequest {
    let mut receipts = remote.receipts;
    receipts[0].peer = remote.member;
    FenceRequest {
        epoch: remote.epoch,
        receipts,
        holder: OWNER.into(),
    }
}

#[test]
fn two_images_replay_unacked_prefix_missing_suffix_and_local_tail() {
    let (mut a, mut b) = pair();
    // First delivered, second lost in flight. The ACK is lost too.
    for i in 1..=2 {
        a.admit(&ip(i)).unwrap();
    }
    let old = fly(&mut a, real(1, B));
    b.receive(real(1, A), &old[0], |_| Ok(())).unwrap();
    let ah = a.freeze().unwrap();
    let bh = b.freeze().unwrap();
    b.receive(real(1, A), &old[1], |_| panic!()).unwrap();
    a.admit(&ip(3)).unwrap();
    assert!(fly(&mut a, real(1, B)).is_empty());
    let ab = a.fence(&fence(bh)).unwrap();
    let bb = b.fence(&fence(ah)).unwrap();
    verify(&[ab.clone(), bb.clone()], OWNER).unwrap();
    let edge = &ab.edges[0];
    assert_eq!(
        (
            edge.trimmed,
            edge.received_by_peer,
            edge.transmitted,
            edge.issued
        ),
        (0, 1, 2, 3)
    );
    a.admit(&ip(4)).unwrap();
    assert_eq!(a.report().queued, 1);

    for n in [1u8, 2, 3] {
        let (mut a, mut b) = (a.clone(), b.clone());
        assert_eq!(a.check_image(OWNER).unwrap(), ab);
        assert_eq!(b.check_image(OWNER).unwrap(), bb);
        if n != 1 {
            a.remap(n.into(), &route(n, B)).unwrap();
            b.remap(n.into(), &route(n, A)).unwrap();
        }
        a.open().unwrap();
        b.open().unwrap();
        let frames = fly(&mut a, real(n, B));
        let mut received = vec![];
        if n != 1 {
            // Even an address reused by the new branch can't smuggle
            // an old epoch into the receiver's kernel.
            b.receive(real(n, A), &old[1], |_| panic!()).unwrap();
            assert_eq!(b.report().rejected, 1);
        }
        for i in [0, 2, 1, 1, 2, 3] {
            b.receive(real(n, A), &frames[i], |bytes| {
                received.push(bytes.to_vec());
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(received, [ip(2), ip(3), ip(4)]);
        assert_eq!(a.report().replayed, 4);
        assert_eq!(b.report().duplicates, 2);
        assert_eq!(b.report().out_of_order, 1);
        let ack = fly(&mut b, real(n, A));
        a.receive(real(n, B), &ack[0], |_| panic!()).unwrap();
        assert_eq!(a.queued(), 0);
    }
}

#[test]
fn no_false_witness_on_failure() {
    let (mut a, mut b) = pair();
    a.admit(&ip(1)).unwrap();
    let packet = fly(&mut a, real(1, B)).pop().unwrap();
    assert!(b.receive(real(1, A), &packet, |_| Err("full")).is_err());
    let bh = b.freeze().unwrap();
    assert_eq!(bh.receipts[0].received, 0);
    assert!(a.remap(2, &route(2, B)).is_err());
    a.freeze().unwrap();
    let req = fence(bh);
    let mut bad = req.clone();
    bad.receipts[0].digest[5] ^= 1;
    assert!(a.fence(&bad).is_err());
    a.fence(&req).unwrap();
    assert!(a.check_image("other").is_err());
    a.book.as_mut().unwrap().edges[0].issued_digest[31] ^= 1;
    assert!(a.check_image(OWNER).is_err());
    a.stats.tun_drops = 1;
    assert!(a.healthy().is_err());
}

#[test]
fn bounded_even_after_fence() {
    let (mut a, mut b) = pair();
    a.freeze().unwrap();
    a.fence(&fence(b.freeze().unwrap())).unwrap();
    for _ in 0..MAX_PACKETS {
        a.admit(&ip(1)).unwrap();
    }
    assert!(!a.can_read());
    assert!(a.admit(&ip(1)).is_err());
    assert_eq!(a.queued(), MAX_PACKETS);
}

#[test]
fn never_open_a_faulted_branch() {
    let (mut a, _) = pair();
    a.freeze().unwrap();
    a.record_failure("failed before commit");
    assert!(a.open().is_err());
    assert!(a.held);
}

// The oracle is just the original application byte stream. Never use a relay
// counter to decide which packets the receiver should ultimately see.
fn deliver(b: &mut Engine, net: u8, frame: &[u8], delivered: &mut Vec<Vec<u8>>) {
    b.receive(real(net, A), frame, |body| {
        delivered.push(body.to_vec());
        Ok(())
    })
    .unwrap();
}

#[test]
fn enumerate_11250_bounded_delivery_and_hold_schedules() {
    let expected: Vec<_> = (1..=4).map(ip).collect();
    let mut checked = 0;
    // Before capture: two delivery slots. Each can do nothing, deliver
    // packet 1 or 2 with a lost ACK, or deliver 1 or 2 with an ACK.
    // Each endpoint can freeze before, between or after those slots.
    for a_at in 0..3 {
        for b_at in 0..3 {
            for schedule in 0..25usize {
                let (mut a, mut b) = pair();
                let mut seen = vec![];
                for packet in &expected[..2] {
                    a.admit(packet).unwrap();
                }
                let old = fly(&mut a, real(1, B));
                let (mut ah, mut bh) = (None, None);
                for (slot, event) in [schedule % 5, schedule / 5, 0].into_iter().enumerate() {
                    if slot == a_at {
                        ah = Some(a.freeze().unwrap());
                    }
                    if slot == b_at {
                        bh = Some(b.freeze().unwrap());
                    }
                    if event == 0 {
                        continue;
                    }
                    deliver(&mut b, 1, &old[(event - 1) % 2], &mut seen);
                    for ack in fly(&mut b, real(1, A)) {
                        if event > 2 {
                            a.receive(real(1, B), &ack, |_| panic!()).unwrap();
                        }
                    }
                }
                assert!(expected.starts_with(&seen));
                a.admit(&expected[2]).unwrap();
                let ab = a.fence(&fence(bh.unwrap())).unwrap();
                let bb = b.fence(&fence(ah.unwrap())).unwrap();
                verify(&[ab.clone(), bb.clone()], OWNER).unwrap();
                a.admit(&expected[3]).unwrap();
                assert_eq!(a.check_image(OWNER).unwrap(), ab);
                assert_eq!(b.check_image(OWNER).unwrap(), bb);
                for net in [1u8, 2] {
                    let (mut tx, mut rx) = (a.clone(), b.clone());
                    if net == 2 {
                        tx.remap(2, &route(net, B)).unwrap();
                        rx.remap(2, &route(net, A)).unwrap();
                    }
                    tx.open().unwrap();
                    rx.open().unwrap();
                    let frames = fly(&mut tx, real(net, B));
                    // Two more slots, each a loss or a choice of any of the
                    // four payloads. Already trimmed frames cannot be retried.
                    for after in 0..25u8 {
                        let (mut sender, mut receiver) = (tx.clone(), rx.clone());
                        let mut log = seen.clone();
                        if net == 2 {
                            for stale in &old {
                                receiver.receive(real(net, A), stale, |_| panic!()).unwrap();
                            }
                            assert_eq!(receiver.report().rejected, 2);
                        }
                        for seq in [after % 5, after / 5] {
                            if let Some(frame) = frames.iter().find(|p| p.last() == Some(&seq)) {
                                deliver(&mut receiver, net, frame, &mut log);
                            }
                        }
                        assert!(expected.starts_with(&log));
                        // Loss ends. Deliver the retained flight in order
                        // twice, then check both bytes and journal drainage.
                        for frame in frames.iter().chain(&frames) {
                            deliver(&mut receiver, net, frame, &mut log);
                        }
                        assert_eq!(log, expected, "{a_at} {b_at} {schedule} {net} {after}");
                        for ack in fly(&mut receiver, real(net, A)) {
                            sender.receive(real(net, B), &ack, |_| panic!()).unwrap();
                        }
                        assert_eq!(sender.queued(), 0);
                        checked += 1;
                    }
                }
            }
        }
    }
    assert_eq!(checked, 11_250);
}
