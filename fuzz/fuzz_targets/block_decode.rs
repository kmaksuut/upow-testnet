#![no_main]
use libfuzzer_sys::fuzz_target;
use upow_primitives::Block;

fuzz_target!(|data: &[u8]| {
    if let Ok(blk) = Block::decode(data) {
        let enc = blk.encode().expect("decoded block must re-encode");
        assert_eq!(enc.as_slice(), data);
    }
});
