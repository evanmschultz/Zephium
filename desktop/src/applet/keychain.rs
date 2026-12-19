//! The keys of applets' outside AI connections, in the login Keychain: one
//! generic password per connection, under a service of this app's own
//! identity and the account `<applet>/<connection>`. A development build
//! (another bundle identifier) keeps keys of its own, so its sweep of keys
//! no applet owns can never touch the installed app's. Error words carry the
//! Keychain's status code, never a key.

use security_framework::item::{ItemClass, ItemSearchOptions, Limit};
use security_framework::os::macos::keychain::SecKeychain;
use security_framework::os::macos::passwords::find_generic_password;
use zephium_applet::connections::{key_account, Key, KeyStore};

/// `errSecItemNotFound` (SecBase.h).
const NOT_FOUND: i32 = -25300;
/// The account attribute's name in a search result (`kSecAttrAccount`).
const ACCOUNT: &str = "acct";

/// The service every connection key of this app is kept under.
pub(super) fn service_for(identifier: &str) -> String {
    format!("{identifier}.applet-connection")
}

/// The login Keychain, under `service`.
pub(super) struct Keychain {
    service: String,
}

impl Keychain {
    pub(super) fn new(identifier: &str) -> Self {
        Self {
            service: service_for(identifier),
        }
    }

    fn keychain() -> Result<SecKeychain, String> {
        SecKeychain::default()
            .map_err(|e| format!("the Keychain could not be opened (error {})", e.code()))
    }

    fn search(&self, keychain: &SecKeychain) -> ItemSearchOptions {
        let mut options = ItemSearchOptions::new();
        options
            .class(ItemClass::generic_password())
            .keychains(std::slice::from_ref(keychain))
            .service(&self.service);
        options
    }

    fn add(&self, keychain: &SecKeychain, account: &str, key: &Key) -> Result<(), String> {
        keychain
            .add_generic_password(&self.service, account, key.expose().as_bytes())
            .map_err(|e| {
                format!(
                    "the key could not be kept in the Keychain (error {})",
                    e.code()
                )
            })
    }
}

impl KeyStore for Keychain {
    fn put(&self, applet: &str, connection: &str, key: &Key) -> Result<(), String> {
        // The old key is held until the new one is in, and put back if the
        // new one cannot be added.
        let keychain = Self::keychain()?;
        let account = key_account(applet, connection);
        let old = self.get(applet, connection).ok().flatten();
        self.delete(applet, connection)?;
        let added = self.add(&keychain, &account, key);
        if added.is_err() {
            if let Some(old) = old {
                let _ = self.add(&keychain, &account, &old);
            }
        }
        added
    }

    fn get(&self, applet: &str, connection: &str) -> Result<Option<Key>, String> {
        let keychain = Self::keychain()?;
        let account = key_account(applet, connection);
        match find_generic_password(Some(&[keychain]), &self.service, &account) {
            Ok((password, _item)) => std::str::from_utf8(password.as_ref())
                .ok()
                .and_then(|text| Key::parse(text).ok())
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
        let keychain = Self::keychain()?;
        let account = key_account(applet, connection);
        match self.search(&keychain).account(&account).delete() {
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
        let keychain = Self::keychain()?;
        let found = self
            .search(&keychain)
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

#[cfg(test)]
mod tests {
    use super::service_for;

    #[test]
    fn each_identity_keeps_keys_of_its_own() {
        assert_eq!(service_for("app.zephium"), "app.zephium.applet-connection");
        assert_ne!(service_for("app.zephium"), service_for("app.zephium.dev"));
    }
}
