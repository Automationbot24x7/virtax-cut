use super::*;

const ID: &str = "0123456789abcdef0123456789abcdef";
const EPOCH: &str = "11111111111111112222222222222222";
const A: &str = "10.200.0.1";
const B: &str = "10.200.0.2";

fn make_link() -> (Link, Link) {
    let (mut tx, mut rx) = (Link::default(), Link::default());
    for n in 1..=4 {
        tx.push(&[n]).unwrap();
        if n <= 3 {
            tx.sent(n as u64).unwrap();
        }
        if n <= 2 {
            rx.accept(n as u64, &[n], || Ok(())).unwrap();
            if n == 1 {
                tx.acknowledge(rx.prefix()).unwrap();
            }
        }
    }
    (tx, rx)
}

fn book(own: &str, other: &str, a: &Link, b: &Link) -> Book {
    Book {
        holder: ID.into(),
        epoch: EPOCH.into(),
        member: own.into(),
        edges: vec![a.edge(&b.receipt(other.into())).unwrap()],
    }
}

#[test]
fn one_already_seen_one_in_flight_one_untransmitted() {
    let (tx, rx) = make_link();
    let ab = book(A, B, &tx, &rx);
    let ba = book(B, A, &rx, &tx);
    verify(&[ab.clone(), ba.clone()], ID).unwrap();
    let e = &ab.edges[0];
    assert_eq!(
        (e.trimmed, e.received_by_peer, e.transmitted, e.issued),
        (1, 2, 3, 4)
    );
    assert_eq!(tx.retained(), 3);
    for _ in 0..4 {
        let (mut t, mut r) = (tx.clone(), rx.clone());
        let mut accepted = vec![];
        for n in [4, 2, 3, 3, 2, 4, 4] {
            t.sent(n).unwrap();
            let bytes = t.packet(n).unwrap();
            r.accept(n, bytes, || {
                accepted.push(bytes[0]);
                Ok(())
            })
            .unwrap();
        }
        assert_eq!(accepted, [3, 4]);
        t.acknowledge(r.prefix()).unwrap();
        assert_eq!(t.retained(), 0);
    }
}

#[test]
fn failed_injection_never_produces_a_receipt() {
    let mut r = Link::default();
    assert!(r.accept(1, b"x", || Err("TUN write")).is_err());
    assert_eq!(r.prefix(), Prefix::default());
    assert_eq!(r.accept(2, b"y", || panic!()).unwrap(), Arrival::Gap);
    assert_eq!(r.accept(1, b"x", || Ok(())).unwrap(), Arrival::New);
    assert_eq!(r.accept(1, b"x", || panic!()).unwrap(), Arrival::Duplicate);
}

#[test]
fn receipts_and_socket_writes_cannot_skip_the_interval() {
    let (mut s, r) = make_link();
    assert!(s.sent(5).is_err());
    for seq in [2, 4, 5] {
        assert!(s.acknowledge(Prefix { seq, hash: EMPTY }).is_err());
    }
    assert_eq!(s.acknowledge(r.prefix()).unwrap(), 1);
    assert_eq!(s.acknowledge(Prefix::default()).unwrap(), 0);
    assert_eq!(s.acknowledge(r.prefix()).unwrap(), 0);
}

#[test]
fn one_missing_or_changed_byte_is_detected_even_beyond_the_receipt() {
    let (tx, rx) = make_link();
    let prefix = rx.receipt(B.into());
    for n in 0..tx.frames.len() {
        let mut altered = tx.clone();
        altered.frames[n].body[0] ^= 1;
        assert!(altered.edge(&prefix).is_err());
        let mut missing = tx.clone();
        missing.frames.remove(n);
        assert!(missing.edge(&prefix).is_err());
    }
}

#[test]
fn an_orphan_an_overtrim_and_equal_length_divergence_are_refused() {
    let (mut s, r) = make_link();
    let mut p = r.receipt(B.into());
    p.received = 4;
    assert!(s.edge(&p).is_err());
    p.received = 0;
    assert!(s.edge(&p).is_err());
    s.acknowledge(r.prefix()).unwrap();
    let mut p = r.receipt(B.into());
    p.digest[0] ^= 1;
    assert!(s.edge(&p).is_err());
}

#[test]
fn reject_missing_or_duplicated_members_and_mixed_epochs() {
    let (tx, rx) = make_link();
    let ab = book(A, B, &tx, &rx);
    let ba = book(B, A, &rx, &tx);
    assert!(verify(&[], ID).is_err());
    assert!(verify(std::slice::from_ref(&ab), ID).is_err());
    assert!(verify(&[ab.clone(), ab.clone()], ID).is_err());
    for i in 0..7 {
        let mut bad = ba.clone();
        match i {
            0 => bad.holder.clear(),
            1 => bad.epoch = ID.into(),
            2 => bad.edges[0].received += 1,
            3 => bad.edges[0].received_digest[0] ^= 1,
            4 => bad.edges[0].peer = B.into(),
            5 => bad.edges[0].trimmed += 1,
            _ => bad.edges[0].issued_digest.clear(),
        }
        assert!(verify(&[ab.clone(), bad], ID).is_err());
    }
}

#[test]
fn all_short_prefixes_and_ack_delays_reconcile_after_cloning() {
    // Exhaustively cover the possible prefix lengths at each side of a
    // freeze, including packets queued between Hold and Fence, a tail that
    // arrives locally after Fence, stale ACKs and ACKs lost across release.
    for issued in 0..=8u64 {
        for sent in 0..=issued {
            for seen in 0..=sent {
                for trimmed in 0..=seen {
                    let (mut tx, mut rx) = (Link::default(), Link::default());
                    for n in 1..=issued {
                        let bytes = n.to_be_bytes();
                        tx.push(&bytes).unwrap();
                        if n <= sent {
                            tx.sent(n).unwrap();
                        }
                        if n <= seen {
                            rx.accept(n, &bytes, || Ok(())).unwrap();
                            if n == trimmed {
                                tx.acknowledge(rx.prefix()).unwrap();
                            }
                        }
                    }
                    let e = tx.edge(&rx.receipt(B.into())).unwrap();
                    assert_eq!(e.issued - e.received_by_peer, issued - seen);
                    for tail in 0..=2 {
                        let (mut t, mut r) = (tx.clone(), rx.clone());
                        for n in issued + 1..=issued + tail {
                            t.push(&n.to_be_bytes()).unwrap();
                        }
                        let mut actual = vec![];
                        for n in t.base() + 1..=t.end() {
                            t.sent(n).unwrap();
                            let bytes = t.packet(n).unwrap();
                            r.accept(n, bytes, || {
                                actual.push(n);
                                Ok(())
                            })
                            .unwrap();
                            r.accept(n, bytes, || panic!("duplicate injection"))
                                .unwrap();
                        }
                        assert_eq!(actual, (seen + 1..=issued + tail).collect::<Vec<_>>());
                        t.acknowledge(r.prefix()).unwrap();
                        assert_eq!(t.retained(), 0);
                    }
                }
            }
        }
    }
}
