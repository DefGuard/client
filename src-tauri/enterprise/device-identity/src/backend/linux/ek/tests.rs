use super::{parse_chain, ChainFragments, MAX_CERTIFICATES};

const LEAF: &[u8] = include_bytes!("../../../../tests/fixtures/ek-ecc.der");
const CANDIDATE: &[u8] = include_bytes!("../../../../tests/fixtures/ek-rsa.der");

#[test]
fn test_keeps_candidates_up_to_the_certificate_limit() {
    let candidates: Vec<_> = (0..MAX_CERTIFICATES)
        .map(|index| {
            let mut der = CANDIDATE.to_vec();
            // Distinguish the fixtures by signature bytes. Core verifies signatures.
            *der.last_mut().unwrap() = index.try_into().unwrap();
            der
        })
        .collect();
    let fragments = ChainFragments {
        bytes: [LEAF, &candidates.concat()].concat(),
        truncated: false,
    };
    assert_eq!(
        parse_chain(LEAF, &fragments),
        Some((candidates[..MAX_CERTIFICATES - 1].to_vec(), 1))
    );
}

#[test]
fn test_keeps_complete_candidates_only_if_the_read_limit_cut_the_tail() {
    let mut fragments = ChainFragments {
        bytes: [CANDIDATE, &CANDIDATE[..100]].concat(),
        truncated: true,
    };
    assert_eq!(
        parse_chain(LEAF, &fragments),
        Some((vec![CANDIDATE.to_vec()], 0))
    );
    fragments.truncated = false;
    assert_eq!(parse_chain(LEAF, &fragments), None);
}
