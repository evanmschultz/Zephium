//! The keys of applets' outside AI connections, in the iOS Keychain: one
//! generic password per connection, under the service [`SERVICE`] and the
//! account `<applet>/<connection>`, readable after the first unlock since a
//! restart, on this device only (never in a backup that leaves it, never in
//! iCloud). Error words carry the Keychain's status code, never a key.

use security_framework::access_control::{ProtectionMode, SecAccessControl};
use security_framework::item::{ItemClass, ItemSearchOptions, Limit};
use security_framework::passwords::{
    delete_generic_password_options, generic_password, set_generic_password_options,
    PasswordOptions,
};

use crate::applet::connections::{key_account, Key, KeyStore};

/// The Keychain service of every connection key.
const SERVICE: &str = "app.zephium.applet-connection";
/// `errSecItemNotFound` (SecBase.h).
const NOT_FOUND: i32 = -25300;
/// The account attribute's name in a search result (`kSecAttrAccount`).
const ACCOUNT: &str = "acct";

/// The iOS Keychain.
pub(crate) struct Keychain;

fn options(applet: &str, connection: &str) -> PasswordOptions {
    PasswordOptions::new_generic_password(SERVICE, &key_account(applet, connection))
}

fn kept_error(code: i32) -> String {
    format!("the key could not be kept in the Keychain (error {code})")
}

/// Adds the item for `key`, after first unlock, this device only.
fn add(applet: &str, connection: &str, key: &Key) -> Result<(), String> {
    let access = SecAccessControl::create_with_protection(
        Some(ProtectionMode::AccessibleAfterFirstUnlockThisDeviceOnly),
        0,
    )
    .map_err(|e| kept_error(e.code()))?;
    let mut item = options(applet, connection);
    item.set_access_control(access);
    set_generic_password_options(key.expose().as_bytes(), item).map_err(|e| kept_error(e.code()))
}

impl KeyStore for Keychain {
    fn put(&self, applet: &str, connection: &str, key: &Key) -> Result<(), String> {
        // Removed first, so the new item gets the access class above even
        // when an older one had another. The old key is held until the new
        // one is in, and put back if the new one cannot be added.
        let old = self.get(applet, connection).ok().flatten();
        self.delete(applet, connection)?;
        let added = add(applet, connection, key);
        if added.is_err() {
            if let Some(old) = old {
                let _ = add(applet, connection, &old);
            }
        }
        added
    }

    fn get(&self, applet: &str, connection: &str) -> Result<Option<Key>, String> {
        match generic_password(options(applet, connection)) {
            Ok(bytes) => String::from_utf8(bytes)
                .ok()
                .and_then(|text| Key::parse(&text).ok())
                .map(Some)
                .ok_or_else(|| "the key kept in the Keychain does not read".to_owned()),
            Err(e) if e.code() == NOT_FOUND => Ok(None),
            Err(e) => Err(format!(
                "the key could not be read from the Keychain (error {})",
                e.code()
            )),
        }
    }

    fn delete(&self, applet: &str, connection: &str) -> Result<(), String> {
        match delete_generic_password_options(options(applet, connection)) {
            Ok(()) => Ok(()),
            Err(e) if e.code() == NOT_FOUND => Ok(()),
            Err(e) => Err(format!(
                "the key could not be removed from the Keychain (error {})",
                e.code()
            )),
        }
    }

    fn accounts(&self) -> Result<Vec<String>, String> {
        // Attributes only, never the keys themselves.
        let found = ItemSearchOptions::new()
            .class(ItemClass::generic_password())
            .service(SERVICE)
            .load_attributes(true)
            .limit(Limit::All)
            .search();
        match found {
            Ok(items) => Ok(items
                .iter()
                .filter_map(|item| item.simplify_dict()?.remove(ACCOUNT))
                .collect()),
            Err(e) if e.code() == NOT_FOUND => Ok(Vec::new()),
            Err(e) => Err(format!(
                "the Keychain could not be searched (error {})",
                e.code()
            )),
        }
    }
}
