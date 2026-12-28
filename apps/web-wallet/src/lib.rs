//! Isolated, single-use browser worker. Only encrypted recovery material leaves WASM.
use std::cell::RefCell;
use upow_wallet::{AddressNetwork, WalletKeystore};
use zeroize::Zeroize;

#[link(wasm_import_module = "browser")]
extern "C" {
    fn fill_random(address: *mut u8, length: usize) -> i32;
}

fn entropy(buf: &mut [u8]) -> Result<(), getrandom::Error> {
    // SAFETY: the synchronous browser import fills only the supplied writable slice.
    if unsafe { fill_random(buf.as_mut_ptr(), buf.len()) } == 1 {
        Ok(())
    } else {
        Err(getrandom::Error::UNSUPPORTED)
    }
}
getrandom::register_custom_getrandom!(entropy);

thread_local! {
    static INPUT: RefCell<[u8; 256]> = const { RefCell::new([0; 256]) };
    static BACKUP: RefCell<String> = const { RefCell::new(String::new()) };
}
#[no_mangle]
pub extern "C" fn input_ptr() -> *mut u8 {
    INPUT.with(|b| b.as_ptr().cast())
}
#[no_mangle]
pub extern "C" fn backup_ptr() -> *const u8 {
    BACKUP.with_borrow(|b| b.as_ptr())
}
#[no_mangle]
pub extern "C" fn generate(len: usize) -> usize {
    INPUT.with_borrow_mut(|bytes| {
        let result = (|| {
            if !(16..=256).contains(&len) {
                return None;
            }
            let pass = &bytes[..len];
            let wallet = WalletKeystore::generate(AddressNetwork::active()).ok()?;
            let json = wallet.export_encrypted_json(pass).ok()?;
            let restored = WalletKeystore::from_encrypted_json(&json, pass).ok()?;
            (wallet.address == restored.address).then_some(json)
        })();
        bytes.zeroize();
        BACKUP.with_borrow_mut(|b| {
            *b = result.unwrap_or_default();
            b.len()
        })
    })
}
