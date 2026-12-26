use venhall_client::Token;
use venhall_client::session::{MemoryStore, SessionStore};

fn round_trip(store: &dyn SessionStore, origin: &str) {
    let token = Token::new("stored-token").unwrap();
    assert_eq!(store.load(origin).unwrap(), None);
    store.save(origin, &token).unwrap();
    // Aynı kaynağın farklı yazımı aynı kayda gider.
    assert_eq!(store.load(&format!("{origin}/")).unwrap(), Some(token));
    assert_eq!(store.load("https://other.example.test").unwrap(), None);
    store.clear(origin).unwrap();
    store.clear(origin).unwrap();
    assert_eq!(store.load(origin).unwrap(), None);
}

#[test]
fn memory_store_round_trip() {
    round_trip(&MemoryStore::default(), "https://venhall.example.test");
}

/// Gerçek anahtar zincirine yazar; kendi kaydını siler.
#[cfg(any(target_os = "macos", target_os = "windows"))]
#[test]
#[ignore = "işletim sistemi anahtar zincirine yazar"]
fn keychain_round_trip() {
    use venhall_client::session::KeychainStore;

    struct Cleanup<'a>(&'a KeychainStore, String);
    impl Drop for Cleanup<'_> {
        fn drop(&mut self) {
            let _ = self.0.clear(&self.1);
        }
    }

    let store = KeychainStore::with_service("com.venhall.app.test");
    let origin = format!("https://test-{}.example.test", std::process::id());
    let _cleanup = Cleanup(&store, origin.clone());
    round_trip(&store, &origin);
}
