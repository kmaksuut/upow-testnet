#![no_main]
use libfuzzer_sys::fuzz_target;
use upow_primitives::BlockHeader;

fuzz_target!(|data: &[u8]| {
    if let Ok(hdr) = BlockHeader::decode(data) {
        let enc = hdr.encode_checked().expect("decoded header must re-encode");
        assert_eq!(enc.as_slice(), data);
    }
});
