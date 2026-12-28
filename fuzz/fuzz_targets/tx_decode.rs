#![no_main]
use libfuzzer_sys::fuzz_target;
use upow_primitives::{ByteReader, Transaction, TxBody};

fuzz_target!(|data: &[u8]| {
    if let Ok(body) = TxBody::decode(data) {
        let enc = body.encode().expect("decoded body must re-encode");
        assert_eq!(enc.as_slice(), data);
    }
    let mut r = ByteReader::new(data);
    if let Ok(tx) = Transaction::decode_from_reader(&mut r) {
        if r.ensure_finished().is_ok() {
            let enc = tx.encode_framed().expect("decoded tx must re-encode");
            assert_eq!(enc.as_slice(), data);
        }
    }
});
