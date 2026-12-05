#![allow(dead_code)]

// Host-side RFC test vectors for the crypto primitives used by ssh.
// Run: rustc --test tools/ssh_tests.rs --edition=2021 -o build/ssh-tests && build/ssh-tests

#[path = "../src/crypto.rs"]
mod crypto;

use crypto::{base64_encode, chacha20_xor, ed25519_verify, sha512, x25519, Poly1305};

fn hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|byte| format!("{:02x}", byte))
        .collect::<String>()
}

fn unhex(text: &str) -> Vec<u8> {
    assert!(text.len() % 2 == 0);
    (0..text.len() / 2)
        .map(|index| u8::from_str_radix(&text[index * 2..index * 2 + 2], 16).unwrap())
        .collect()
}

#[test]
fn sha512_known_answers() {
    let empty: [u8; 64] = [
        0xcf, 0x83, 0xe1, 0x35, 0x7e, 0xef, 0xb8, 0xbd, 0xf1, 0x54, 0x28, 0x50, 0xd6, 0x6d,
        0x80, 0x07, 0xd6, 0x20, 0xe4, 0x05, 0x0b, 0x57, 0x15, 0xdc, 0x83, 0xf4, 0xa9, 0x21,
        0xd3, 0x6c, 0xe9, 0xce, 0x47, 0xd0, 0xd1, 0x3c, 0x5d, 0x85, 0xf2, 0xb0, 0xff, 0x83,
        0x18, 0xd2, 0x87, 0x7e, 0xec, 0x2f, 0x63, 0xb9, 0x31, 0xbd, 0x47, 0x41, 0x7a, 0x81,
        0xa5, 0x38, 0x32, 0x7a, 0xf9, 0x27, 0xda, 0x3e,
    ];
    assert_eq!(sha512(&[]), empty);
    let abc: [u8; 64] = [
        0xdd, 0xaf, 0x35, 0xa1, 0x93, 0x61, 0x7a, 0xba, 0xcc, 0x41, 0x73, 0x49, 0xae, 0x20,
        0x41, 0x31, 0x12, 0xe6, 0xfa, 0x4e, 0x89, 0xa9, 0x7e, 0xa2, 0x0a, 0x9e, 0xee, 0xe6,
        0x4b, 0x55, 0xd3, 0x9a, 0x21, 0x92, 0x99, 0x2a, 0x27, 0x4f, 0xc1, 0xa8, 0x36, 0xba,
        0x3c, 0x23, 0xa3, 0xfe, 0xeb, 0xbd, 0x45, 0x4d, 0x44, 0x23, 0x64, 0x3c, 0xe8, 0x0e,
        0x2a, 0x9a, 0xc9, 0x4f, 0xa5, 0x4c, 0xa4, 0x9f,
    ];
    assert_eq!(sha512(&[b"abc"]), abc);
}

#[test]
fn x25519_rfc7748() {
    let alice_private: [u8; 32] =
        unhex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a")
            .try_into()
            .unwrap();
    let bob_private: [u8; 32] =
        unhex("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb")
            .try_into()
            .unwrap();
    let bob_public: [u8; 32] =
        unhex("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f")
            .try_into()
            .unwrap();
    let shared: [u8; 32] =
        unhex("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742")
            .try_into()
            .unwrap();

    let mut base = [0u8; 32];
    base[0] = 9;
    let bob_computed = x25519(&bob_private, &base);
    assert_eq!(hex(&bob_computed), hex(&bob_public));

    let shared_a = x25519(&alice_private, &bob_public);
    assert_eq!(hex(&shared_a), hex(&shared));

    let alice_public = x25519(&alice_private, &base);
    let shared_b = x25519(&bob_private, &alice_public);
    assert_eq!(hex(&shared_b), hex(&shared));
}

#[test]
fn chacha20_block_rfc8439() {
    let mut key = [0u8; 32];
    for (index, byte) in key.iter_mut().enumerate() {
        *byte = index as u8;
    }
    let nonce: [u8; 12] = unhex("000000090000004a00000000").try_into().unwrap();
    let mut data = [0u8; 128];
    chacha20_xor(&key, 1, &nonce, &mut data);
    assert_eq!(
        hex(&data[..16]),
        "10f1e7e4d13b5915500fdd1fa32071c4"
    );
    // XOR again restores the original.
    chacha20_xor(&key, 1, &nonce, &mut data);
    assert!(data.iter().all(|&byte| byte == 0));
}

#[test]
fn poly1305_rfc8439() {
    let key: [u8; 32] =
        unhex("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b")
            .try_into()
            .unwrap();
    let message = b"Cryptographic Forum Research Group";
    let tag = crypto::poly1305_mac(&key, &[], message);
    assert_eq!(hex(&tag), "a8061dc1305136c6c22b8baf0c0127a9");
}

#[test]
fn poly1305_chunked_updates() {
    let key: [u8; 32] =
        unhex("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b")
            .try_into()
            .unwrap();
    let message = b"Cryptographic Forum Research Group";
    let mut state = Poly1305::new(&key);
    for byte in message.iter() {
        state.update(core::slice::from_ref(byte));
    }
    assert_eq!(hex(&state.finish()), "a8061dc1305136c6c22b8baf0c0127a9");
}

#[test]
fn ed25519_rfc8032_test1() {
    let public: [u8; 32] =
        unhex("d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a")
            .try_into()
            .unwrap();
    let signature: [u8; 64] = unhex(
        "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555\
         fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
    )
    .try_into()
    .unwrap();
    assert!(ed25519_verify(&public, b"", &signature));

    let mut broken = signature;
    broken[10] ^= 1;
    assert!(!ed25519_verify(&public, b"", &broken));

    let mut wrong_public = public;
    wrong_public[5] ^= 4;
    assert!(!ed25519_verify(&wrong_public, b"", &signature));

    assert!(!ed25519_verify(&public, b"x", &signature));
}

#[test]
fn base64_known_answers() {
    let mut buffer = [0u8; 64];
    let mut check = |input: &[u8], expected: &str| {
        let written = base64_encode(input, &mut buffer);
        assert_eq!(
            std::str::from_utf8(&buffer[..written]).unwrap(),
            expected
        );
    };
    check(b"", "");
    check(b"f", "Zg");
    check(b"fo", "Zm8");
    check(b"foo", "Zm9v");
    check(b"foob", "Zm9vYg");
    check(b"fooba", "Zm9vYmE");
    check(b"foobar", "Zm9vYmFy");
}

#[test]
fn ed25519_rfc8032_test2() {
    let public: [u8; 32] =
        unhex("3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c")
            .try_into()
            .unwrap();
    let signature: [u8; 64] = unhex(
        "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da\
         085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
    )
    .try_into()
    .unwrap();
    assert!(ed25519_verify(&public, &unhex("72"), &signature));
}

#[test]
fn ed25519_rfc8032_test3() {
    let public: [u8; 32] =
        unhex("fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025")
            .try_into()
            .unwrap();
    let signature: [u8; 64] = unhex(
        "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac\
         18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
    )
    .try_into()
    .unwrap();
    assert!(ed25519_verify(&public, &unhex("af82"), &signature));
}

#[test]
fn ed25519_message_needing_extra_padding_block() {
    // Message sizes whose (64 + len) lands in SHA-512's two-block padding
    // window used to fail host key verification.
    let public: [u8; 32] =
        unhex("acf0b95c0daba43e0c1363c7b36a82f6a2a0150046df46a8fe5d8845ab1927e7")
            .try_into()
            .unwrap();
    let message = unhex(
        "1c633c351ca0339d4a9150609d67072687aa68a2def693407c8d99f47185ee58\
         0ff82e9aa8d0395d92fd6179ab96721fc3ce871d26ee53d9",
    );
    let signature: [u8; 64] = unhex(
        "0d5a7010abd8116c80ba53f1d39a0953b18a6110deb2d2837fc7f4a69fb88855\
         f8ed853bfa0ca19dff9e2492adbac205350c0a9a2d6a8fd6e75fe84418567309",
    )
    .try_into()
    .unwrap();
    assert!(ed25519_verify(&public, &message, &signature));
}

#[test]
fn sha512_padding_boundaries() {
    let vectors: [(usize, &str); 6] = [
        (
            111,
            "a1a111449b198d9b1f538bad7f3fc1022b3a5b1a5e90a0bc860de8512746cbc3\
             1599e6c834de3a3235327af0b51ff57bf7acf1974a73014d9c3953812edc7c8d",
        ),
        (
            112,
            "c5fbd731d19d2ae1180f001be72c2c1aaba1d7b094b3748880e24593b8e117a7\
             50e11c1bd867cc2f96dace8c8b74abd2d5c4f236be444e77d30d1916174070b9",
        ),
        (
            127,
            "eab89674feaa34e27aebeeff3c0a4d70070bb872d5e9f186cf1dbbdee517b6e3\
             5724d629ff025a5b07185e911ada7e3c8acf830aa0e4f71777bd2d44f504f7f0",
        ),
        (
            128,
            "1dffd5e3adb71d45d2245939665521ae001a317a03720a45732ba1900ca3b835\
             1fc5c9b4ca513eba6f80bc7b1d1fdad4abd13491cb824d61b08d8c0e1561b3f7",
        ),
        (
            129,
            "1d9da57fbbdab09afb3506ab2d223d06109d65c1c8ad197f50138f714bc4c3f2\
             fe5787922639c680acad1c651f955990425954ce2cba0c5cc83f2667d878eb0f",
        ),
        (
            200,
            "986058e9895e2c2ab8f9e8cbdf801db12a44842a56a91d5a4e87b1fc98b29372\
             2c4664142e42c3c551ff898646268cd92b84ed230b8c94bed7798d4f27cd7465",
        ),
    ];
    for (length, expected) in vectors {
        let data: Vec<u8> = (0..length).map(|index| (index % 256) as u8).collect();
        assert_eq!(hex(&sha512(&[&data])), expected, "length {}", length);
    }
}
