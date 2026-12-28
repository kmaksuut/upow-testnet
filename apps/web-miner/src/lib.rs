//! One isolated worker per session. JS writes a canonical header into this buffer.
use std::cell::RefCell;
use upow_pow::{evaluate_consensus_header_pow, ConsensusPowScratch};
use upow_primitives::{BlockHeader, Target256, HEADER_ENCODED_LEN};

thread_local! {
    static HEADER: RefCell<[u8; HEADER_ENCODED_LEN]> = const { RefCell::new([0; HEADER_ENCODED_LEN]) };
    static SCRATCH: RefCell<Option<ConsensusPowScratch>> = const { RefCell::new(None) };
}

#[no_mangle]
pub extern "C" fn header_ptr() -> *mut u8 {
    HEADER.with(|h| h.as_ptr().cast())
}

#[no_mangle]
pub extern "C" fn attempt(nonce: u64) -> i32 {
    let Ok(mut header) = HEADER.with(|h| BlockHeader::decode(&*h.borrow())) else {
        return -1;
    };
    header.nonce = nonce;
    SCRATCH.with_borrow_mut(|slot| {
        if slot.is_none() {
            *slot = ConsensusPowScratch::try_new_devnet().ok();
        }
        let Some(scratch) = slot else { return -2 };
        evaluate_consensus_header_pow(&header, &header.target, &Target256::POW_LIMIT, scratch)
            .map(|r| i32::from(r.accepted))
            .unwrap_or(-1)
    })
}

#[cfg(target_arch = "wasm32")]
fn unavailable(_: &mut [u8]) -> Result<(), getrandom::Error> {
    Err(getrandom::Error::UNSUPPORTED)
}
#[cfg(target_arch = "wasm32")]
getrandom::register_custom_getrandom!(unavailable);
