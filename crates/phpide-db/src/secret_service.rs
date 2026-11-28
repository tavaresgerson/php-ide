//! Secrets in the desktop keyring through the freedesktop Secret Service
//! D-Bus API (GNOME Keyring, KWallet, KeePassXC…), with no helper program.
//!
//! - Items carry the attributes `application = io.github.tavaresgerson.PhpIde`
//!   and `key = <secret_ref>`; items written by the old `secret-tool` backend
//!   (attribute `chave = <secret_ref>`) are still read and deleted.
//! - The `plain` session algorithm is used: the secret crosses the local
//!   session bus unencrypted, as with `secret-tool`. The bus is private to the
//!   user's login session.
//! - A locked keyring asks the desktop to unlock it (the "prompt"); the call
//!   waits for the user, up to [`PROMPT_TIMEOUT`].
//!
//! Every call blocks: run them on a worker thread, never on the UI thread.

use std::collections::HashMap;
use std::sync::mpsc;
use std::time::Duration;

use phpide_core::{Component, ErrorKind, IdeError};
use zbus::blocking::{Connection, MessageIterator};
use zbus::message::Type as MessageType;
use zbus::zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value};
use zbus::MatchRule;

use crate::secrets::SecretStore;

pub const APPLICATION: &str = "io.github.tavaresgerson.PhpIde";
const LEGACY_ATTRIBUTE: &str = "chave";
const BUS_NAME: &str = "org.freedesktop.secrets";
const SERVICE_PATH: &str = "/org/freedesktop/secrets";
const SERVICE: &str = "org.freedesktop.Secret.Service";
const COLLECTION: &str = "org.freedesktop.Secret.Collection";
const ITEM: &str = "org.freedesktop.Secret.Item";
const PROMPT: &str = "org.freedesktop.Secret.Prompt";
/// How long an unlock prompt may stay open waiting for the user.
pub const PROMPT_TIMEOUT: Duration = Duration::from_secs(120);

/// `(session, parameters, value, content_type)` as in the specification.
type Secret = (OwnedObjectPath, Vec<u8>, Vec<u8>, String);

pub struct SecretServiceStore {
    conn: Connection,
    /// `org.freedesktop.secrets` on the session bus; `None` on a direct
    /// (peer-to-peer) connection, as in the tests.
    destination: Option<&'static str>,
    session: OwnedObjectPath,
    prompt_timeout: Duration,
}

impl SecretServiceStore {
    /// Connects to the keyring of the user's session.
    pub fn connect() -> Result<Self, IdeError> {
        let conn = Connection::session().map_err(|error| dbus_error("session bus", error))?;
        Self::with_connection(conn, Some(BUS_NAME))
    }

    /// Uses an existing connection (`destination` is `None` for a direct one).
    pub fn with_connection(
        conn: Connection,
        destination: Option<&'static str>,
    ) -> Result<Self, IdeError> {
        let mut store = Self {
            conn,
            destination,
            session: ObjectPath::from_static_str_unchecked("/").into(),
            prompt_timeout: PROMPT_TIMEOUT,
        };
        let (_, session): (OwnedValue, OwnedObjectPath) = store.call(
            SERVICE_PATH,
            SERVICE,
            "OpenSession",
            &("plain", Value::from("")),
        )?;
        store.session = session;
        Ok(store)
    }

    pub fn with_prompt_timeout(mut self, timeout: Duration) -> Self {
        self.prompt_timeout = timeout;
        self
    }

    fn call<B, R>(&self, path: &str, interface: &str, method: &str, body: &B) -> Result<R, IdeError>
    where
        B: serde::Serialize + zbus::zvariant::DynamicType,
        R: for<'d> serde::Deserialize<'d> + zbus::zvariant::Type,
    {
        let operation = format!("{interface}.{method}");
        let reply = self
            .conn
            .call_method(self.destination, path, Some(interface), method, body)
            .map_err(|error| dbus_error(&operation, error))?;
        reply
            .body()
            .deserialize::<R>()
            .map_err(|error| dbus_error(&operation, error))
    }

    /// Items with exactly these attributes: `(unlocked, locked)`.
    fn search(&self, attributes: &HashMap<&str, &str>) -> Result<Vec<OwnedObjectPath>, IdeError> {
        let (unlocked, locked): (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) =
            self.call(SERVICE_PATH, SERVICE, "SearchItems", &(attributes,))?;
        Ok(unlocked.into_iter().chain(locked).collect())
    }

    fn items_for(&self, key: &str) -> Result<Vec<OwnedObjectPath>, IdeError> {
        let current = self.search(&HashMap::from([("application", APPLICATION), ("key", key)]))?;
        if !current.is_empty() {
            return Ok(current);
        }
        self.search(&HashMap::from([(LEGACY_ATTRIBUTE, key)]))
    }

    /// Unlocks `objects` (items or collections), prompting when needed.
    fn unlock(&self, objects: &[OwnedObjectPath]) -> Result<(), IdeError> {
        let (_, prompt): (Vec<OwnedObjectPath>, OwnedObjectPath) =
            self.call(SERVICE_PATH, SERVICE, "Unlock", &(objects,))?;
        self.complete(&prompt).map(|_| ())
    }

    /// Runs a prompt (`/` means none) and returns its result value.
    fn complete(&self, prompt: &OwnedObjectPath) -> Result<Option<OwnedValue>, IdeError> {
        if prompt.as_str() == "/" {
            return Ok(None);
        }
        // Subscribe before showing the prompt so the answer cannot be missed.
        let rule = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface(PROMPT)
            .and_then(|rule| rule.member("Completed"))
            .and_then(|rule| rule.path(prompt.as_str()))
            .map_err(|error| dbus_error("prompt rule", error))?
            .build();
        let messages = MessageIterator::for_match_rule(rule, &self.conn, Some(4))
            .map_err(|error| dbus_error("prompt subscribe", error))?;
        let (sender, receiver) = mpsc::channel();
        std::thread::spawn(move || {
            if let Some(Ok(message)) = { messages }.next() {
                let _ = sender.send(message.body().deserialize::<(bool, OwnedValue)>());
            }
        });
        self.call::<_, ()>(prompt.as_str(), PROMPT, "Prompt", &("",))?;
        match receiver.recv_timeout(self.prompt_timeout) {
            Ok(Ok((false, result))) => Ok(Some(result)),
            Ok(Ok((true, _))) => Err(keyring_error(
                "unlock",
                ErrorKind::Cancelled,
                "the keyring was not unlocked",
                "unlock the keyring when asked to use stored credentials",
            )),
            Ok(Err(error)) => Err(dbus_error("prompt reply", error)),
            Err(_) => {
                let _ = self.call::<_, ()>(prompt.as_str(), PROMPT, "Dismiss", &());
                Err(keyring_error(
                    "unlock",
                    ErrorKind::Timeout,
                    "the keyring unlock prompt timed out",
                    "unlock the keyring and try again",
                ))
            }
        }
    }

    /// Where new items go: the `default` alias, else the `login` collection
    /// (a fresh profile or a headless session may have no alias yet), else a
    /// new default collection — as libsecret does. Creating one shows the
    /// desktop's prompt to choose its password.
    fn default_collection(&self) -> Result<OwnedObjectPath, IdeError> {
        for alias in ["default", "login"] {
            let collection: OwnedObjectPath =
                self.call(SERVICE_PATH, SERVICE, "ReadAlias", &(alias,))?;
            if collection.as_str() != "/" {
                return Ok(collection);
            }
        }
        let properties: HashMap<&str, Value> = HashMap::from([(
            "org.freedesktop.Secret.Collection.Label",
            Value::from("Default keyring"),
        )]);
        let (collection, prompt): (OwnedObjectPath, OwnedObjectPath) = self.call(
            SERVICE_PATH,
            SERVICE,
            "CreateCollection",
            &(properties, "default"),
        )?;
        if collection.as_str() != "/" {
            return Ok(collection);
        }
        let created = self
            .complete(&prompt)?
            .and_then(|value| OwnedObjectPath::try_from(value).ok())
            .filter(|path| path.as_str() != "/");
        created.ok_or_else(|| {
            keyring_error(
                "default collection",
                ErrorKind::NotFound,
                "the keyring has no default collection",
                "create a default keyring in the desktop's passwords app",
            )
        })
    }
}

impl SecretStore for SecretServiceStore {
    fn backend_name(&self) -> &'static str {
        "system keyring (Secret Service)"
    }

    fn set(&mut self, key: &str, value: &str) -> Result<(), IdeError> {
        let collection = self.default_collection()?;
        let attributes = HashMap::from([("application", APPLICATION), ("key", key)]);
        let label = format!("PHP IDE: {key}");
        let properties: HashMap<&str, Value> = HashMap::from([
            (
                "org.freedesktop.Secret.Item.Label",
                Value::from(label.as_str()),
            ),
            (
                "org.freedesktop.Secret.Item.Attributes",
                Value::from(attributes),
            ),
        ]);
        let secret = (
            self.session.clone(),
            Vec::<u8>::new(),
            value.as_bytes().to_vec(),
            "text/plain".to_string(),
        );
        let (item, prompt): (OwnedObjectPath, OwnedObjectPath) = self.call(
            collection.as_str(),
            COLLECTION,
            "CreateItem",
            &(properties, secret, true),
        )?;
        if item.as_str() == "/" {
            // Locked collection: the prompt unlocks it and creates the item.
            self.complete(&prompt)?;
        }
        // Items of the old backend for the same key would shadow nothing but
        // would linger: remove them.
        for legacy in self.search(&HashMap::from([(LEGACY_ATTRIBUTE, key)]))? {
            let prompt: OwnedObjectPath = self.call(legacy.as_str(), ITEM, "Delete", &())?;
            self.complete(&prompt)?;
        }
        Ok(())
    }

    fn get(&self, key: &str) -> Result<Option<String>, IdeError> {
        let items = self.items_for(key)?;
        let Some(item) = items.first() else {
            return Ok(None);
        };
        self.unlock(std::slice::from_ref(item))?;
        let secrets: HashMap<OwnedObjectPath, Secret> = self.call(
            SERVICE_PATH,
            SERVICE,
            "GetSecrets",
            &(std::slice::from_ref(item), &self.session),
        )?;
        let Some((_, _, value, _)) = secrets.into_values().next() else {
            return Ok(None);
        };
        String::from_utf8(value).map(Some).map_err(|_| {
            keyring_error(
                "read",
                ErrorKind::InvalidConfig,
                "the stored credential is not text",
                "enter the credential again",
            )
        })
    }

    fn delete(&mut self, key: &str) -> Result<(), IdeError> {
        for item in self.items_for(key)? {
            let prompt: OwnedObjectPath = self.call(item.as_str(), ITEM, "Delete", &())?;
            self.complete(&prompt)?;
        }
        Ok(())
    }
}

fn keyring_error(operation: &str, kind: ErrorKind, message: &str, action: &str) -> IdeError {
    IdeError::new(
        Component::Db,
        format!("keyring {operation}"),
        kind,
        message,
        action,
    )
}

fn dbus_error(operation: &str, error: impl std::fmt::Display) -> IdeError {
    keyring_error(
        operation,
        ErrorKind::Other,
        "the system keyring did not answer",
        "check that a keyring service (GNOME Keyring, KWallet, KeePassXC) is running and unlocked",
    )
    .with_detail(error.to_string())
}

#[cfg(test)]
mod tests {
    //! A fake Secret Service on a direct D-Bus connection (no bus daemon):
    //! service, default collection, items and prompts, with locked items,
    //! a locked collection and dismissed prompts.

    use std::collections::BTreeMap;
    use std::sync::{Arc, Mutex};

    use zbus::object_server::SignalEmitter;
    use zbus::ObjectServer;

    use super::*;

    const COLLECTION_PATH: &str = "/org/freedesktop/secrets/collection/login";

    #[derive(Default)]
    struct State {
        items: BTreeMap<String, FakeItemData>,
        next: u32,
        collection_locked: bool,
        dismiss_prompts: bool,
        prompts_shown: u32,
    }

    #[derive(Clone)]
    struct FakeItemData {
        attributes: HashMap<String, String>,
        secret: Vec<u8>,
        locked: bool,
    }

    type Shared = Arc<Mutex<State>>;

    fn path(text: String) -> OwnedObjectPath {
        ObjectPath::try_from(text).unwrap().into()
    }

    fn root() -> OwnedObjectPath {
        path("/".into())
    }

    enum Action {
        UnlockItems(Vec<OwnedObjectPath>),
        CreateItem(FakeItemData),
    }

    /// Adds an item to the state and serves it; returns its path.
    async fn add_item(
        state: &Shared,
        server: &ObjectServer,
        data: FakeItemData,
    ) -> OwnedObjectPath {
        let item_path = {
            let mut state = state.lock().unwrap();
            // `replace`: an item with the same attributes is overwritten.
            state
                .items
                .retain(|_, item| item.attributes != data.attributes);
            state.next += 1;
            let item_path = format!("{COLLECTION_PATH}/{}", state.next);
            state.items.insert(item_path.clone(), data);
            item_path
        };
        server
            .at(
                item_path.as_str(),
                FakeItem {
                    state: state.clone(),
                    path: item_path.clone(),
                },
            )
            .await
            .unwrap();
        path(item_path)
    }

    async fn add_prompt(state: &Shared, server: &ObjectServer, action: Action) -> OwnedObjectPath {
        let prompt_path = {
            let mut state = state.lock().unwrap();
            state.next += 1;
            format!("/org/freedesktop/secrets/prompt/{}", state.next)
        };
        server
            .at(
                prompt_path.as_str(),
                FakePrompt {
                    state: state.clone(),
                    action: Mutex::new(Some(action)),
                },
            )
            .await
            .unwrap();
        path(prompt_path)
    }

    struct FakeService(Shared);

    #[zbus::interface(name = "org.freedesktop.Secret.Service")]
    impl FakeService {
        fn open_session(
            &self,
            algorithm: &str,
            _input: OwnedValue,
        ) -> zbus::fdo::Result<(OwnedValue, OwnedObjectPath)> {
            if algorithm != "plain" {
                return Err(zbus::fdo::Error::NotSupported(algorithm.into()));
            }
            Ok((
                Value::from("").try_to_owned().unwrap(),
                path("/org/freedesktop/secrets/session/1".into()),
            ))
        }

        fn search_items(
            &self,
            attributes: HashMap<String, String>,
        ) -> (Vec<OwnedObjectPath>, Vec<OwnedObjectPath>) {
            let state = self.0.lock().unwrap();
            let (mut unlocked, mut locked) = (Vec::new(), Vec::new());
            for (item_path, item) in &state.items {
                if attributes
                    .iter()
                    .all(|(key, value)| item.attributes.get(key) == Some(value))
                {
                    if item.locked {
                        locked.push(path(item_path.clone()));
                    } else {
                        unlocked.push(path(item_path.clone()));
                    }
                }
            }
            (unlocked, locked)
        }

        async fn unlock(
            &self,
            objects: Vec<OwnedObjectPath>,
            #[zbus(object_server)] server: &ObjectServer,
        ) -> (Vec<OwnedObjectPath>, OwnedObjectPath) {
            let any_locked = {
                let state = self.0.lock().unwrap();
                objects.iter().any(|object| {
                    state
                        .items
                        .get(object.as_str())
                        .is_some_and(|item| item.locked)
                })
            };
            if !any_locked {
                return (objects, root());
            }
            let prompt = add_prompt(&self.0, server, Action::UnlockItems(objects)).await;
            (Vec::new(), prompt)
        }

        fn get_secrets(
            &self,
            items: Vec<OwnedObjectPath>,
            session: OwnedObjectPath,
        ) -> HashMap<OwnedObjectPath, Secret> {
            let state = self.0.lock().unwrap();
            items
                .into_iter()
                .filter_map(|item| {
                    let data = state.items.get(item.as_str())?;
                    (!data.locked).then(|| {
                        (
                            item,
                            (
                                session.clone(),
                                Vec::new(),
                                data.secret.clone(),
                                "text/plain".to_string(),
                            ),
                        )
                    })
                })
                .collect()
        }

        fn read_alias(&self, name: &str) -> OwnedObjectPath {
            if name == "default" {
                path(COLLECTION_PATH.into())
            } else {
                root()
            }
        }
    }

    struct FakeCollection(Shared);

    #[zbus::interface(name = "org.freedesktop.Secret.Collection")]
    impl FakeCollection {
        async fn create_item(
            &self,
            properties: HashMap<String, OwnedValue>,
            secret: Secret,
            replace: bool,
            #[zbus(object_server)] server: &ObjectServer,
        ) -> zbus::fdo::Result<(OwnedObjectPath, OwnedObjectPath)> {
            assert!(replace, "the client always replaces");
            let attributes = properties
                .get("org.freedesktop.Secret.Item.Attributes")
                .cloned()
                .map(HashMap::<String, String>::try_from)
                .transpose()
                .map_err(|error| zbus::fdo::Error::InvalidArgs(error.to_string()))?
                .unwrap_or_default();
            let data = FakeItemData {
                attributes,
                secret: secret.2,
                locked: false,
            };
            if self.0.lock().unwrap().collection_locked {
                let prompt = add_prompt(&self.0, server, Action::CreateItem(data)).await;
                return Ok((root(), prompt));
            }
            Ok((add_item(&self.0, server, data).await, root()))
        }
    }

    struct FakeItem {
        state: Shared,
        path: String,
    }

    #[zbus::interface(name = "org.freedesktop.Secret.Item")]
    impl FakeItem {
        fn delete(&self) -> OwnedObjectPath {
            self.state.lock().unwrap().items.remove(&self.path);
            root()
        }
    }

    struct FakePrompt {
        state: Shared,
        action: Mutex<Option<Action>>,
    }

    #[zbus::interface(name = "org.freedesktop.Secret.Prompt")]
    impl FakePrompt {
        async fn prompt(
            &self,
            _window_id: &str,
            #[zbus(signal_emitter)] emitter: SignalEmitter<'_>,
            #[zbus(object_server)] server: &ObjectServer,
        ) -> zbus::fdo::Result<()> {
            let dismissed = {
                let mut state = self.state.lock().unwrap();
                state.prompts_shown += 1;
                state.dismiss_prompts
            };
            if dismissed {
                Self::completed(&emitter, true, Value::from("")).await?;
                return Ok(());
            }
            let action = self.action.lock().unwrap().take();
            match action {
                Some(Action::UnlockItems(objects)) => {
                    let mut state = self.state.lock().unwrap();
                    for object in &objects {
                        if let Some(item) = state.items.get_mut(object.as_str()) {
                            item.locked = false;
                        }
                    }
                }
                Some(Action::CreateItem(data)) => {
                    self.state.lock().unwrap().collection_locked = false;
                    add_item(&self.state, server, data).await;
                }
                None => {}
            }
            Self::completed(&emitter, false, Value::from("")).await?;
            Ok(())
        }

        fn dismiss(&self) {}

        #[zbus(signal)]
        async fn completed(
            emitter: &SignalEmitter<'_>,
            dismissed: bool,
            result: Value<'_>,
        ) -> zbus::Result<()>;
    }

    /// The fake service and a store connected to it. Keep the returned
    /// server connection alive for the duration of the test.
    // `unix_stream` is deprecated only because it breaks with zbus's tokio
    // feature, which this workspace does not use.
    #[allow(deprecated)]
    fn fake(state: &Shared) -> (Connection, SecretServiceStore) {
        let (server_end, client_end) = std::os::unix::net::UnixStream::pair().unwrap();
        let server_state = state.clone();
        let server = std::thread::spawn(move || {
            zbus::blocking::connection::Builder::unix_stream(server_end)
                .server(zbus::Guid::generate())
                .unwrap()
                .p2p()
                .serve_at(SERVICE_PATH, FakeService(server_state.clone()))
                .unwrap()
                .serve_at(COLLECTION_PATH, FakeCollection(server_state))
                .unwrap()
                .build()
                .unwrap()
        });
        let client = zbus::blocking::connection::Builder::unix_stream(client_end)
            .p2p()
            .build()
            .unwrap();
        let server = server.join().unwrap();
        let store = SecretServiceStore::with_connection(client, None)
            .unwrap()
            .with_prompt_timeout(Duration::from_secs(5));
        (server, store)
    }

    #[test]
    fn stores_reads_replaces_and_deletes() {
        let state = Shared::default();
        let (_server, mut store) = fake(&state);
        assert_eq!(store.get("pg-main").unwrap(), None);
        store.set("pg-main", " user:p@ss w0rd ção ").unwrap();
        assert_eq!(
            store.get("pg-main").unwrap().as_deref(),
            Some(" user:p@ss w0rd ção ")
        );
        store.set("pg-main", "user:new").unwrap();
        assert_eq!(state.lock().unwrap().items.len(), 1, "replaced, not added");
        assert_eq!(store.get("pg-main").unwrap().as_deref(), Some("user:new"));
        let item = state
            .lock()
            .unwrap()
            .items
            .values()
            .next()
            .cloned()
            .unwrap();
        assert_eq!(item.attributes["application"], APPLICATION);
        assert_eq!(item.attributes["key"], "pg-main");
        store.delete("pg-main").unwrap();
        assert_eq!(store.get("pg-main").unwrap(), None);
        store.delete("pg-main").unwrap();
    }

    #[test]
    fn items_of_the_old_secret_tool_backend_are_read_then_replaced() {
        let state = Shared::default();
        let (_server, mut store) = fake(&state);
        state.lock().unwrap().items.insert(
            format!("{COLLECTION_PATH}/legacy"),
            FakeItemData {
                attributes: HashMap::from([("chave".into(), "old".into())]),
                secret: b"user:legacy".to_vec(),
                locked: false,
            },
        );
        // Served so that Delete reaches it.
        _server
            .object_server()
            .at(
                format!("{COLLECTION_PATH}/legacy").as_str(),
                FakeItem {
                    state: state.clone(),
                    path: format!("{COLLECTION_PATH}/legacy"),
                },
            )
            .unwrap();
        assert_eq!(store.get("old").unwrap().as_deref(), Some("user:legacy"));
        store.set("old", "user:moved").unwrap();
        let items = state.lock().unwrap().items.clone();
        assert_eq!(items.len(), 1, "the legacy item was removed");
        assert_eq!(store.get("old").unwrap().as_deref(), Some("user:moved"));
    }

    #[test]
    fn a_locked_item_is_unlocked_through_the_prompt() {
        let state = Shared::default();
        let (_server, mut store) = fake(&state);
        store.set("k", "user:pw").unwrap();
        for item in state.lock().unwrap().items.values_mut() {
            item.locked = true;
        }
        assert_eq!(store.get("k").unwrap().as_deref(), Some("user:pw"));
        assert_eq!(state.lock().unwrap().prompts_shown, 1);
    }

    #[test]
    fn a_locked_collection_prompts_before_storing() {
        let state = Shared::default();
        state.lock().unwrap().collection_locked = true;
        let (_server, mut store) = fake(&state);
        store.set("k", "user:pw").unwrap();
        assert_eq!(state.lock().unwrap().prompts_shown, 1);
        assert_eq!(store.get("k").unwrap().as_deref(), Some("user:pw"));
    }

    #[test]
    fn a_dismissed_prompt_is_a_cancel() {
        let state = Shared::default();
        let (_server, mut store) = fake(&state);
        store.set("k", "user:pw").unwrap();
        {
            let mut state = state.lock().unwrap();
            state.dismiss_prompts = true;
            for item in state.items.values_mut() {
                item.locked = true;
            }
        }
        assert_eq!(store.get("k").unwrap_err().kind, ErrorKind::Cancelled);
    }

    #[test]
    fn the_old_plain_text_file_is_moved_into_the_keyring() {
        let state = Shared::default();
        let (_server, mut store) = fake(&state);
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("secrets.json");
        std::fs::write(&file, r#"{"a":"user:1","b":"user:2"}"#).unwrap();
        assert_eq!(
            crate::secrets::import_legacy_file(&mut store, &file).unwrap(),
            2
        );
        assert!(!file.exists(), "the plain-text file is gone");
        assert_eq!(store.get("b").unwrap().as_deref(), Some("user:2"));
        assert_eq!(
            crate::secrets::import_legacy_file(&mut store, &file).unwrap(),
            0
        );
    }

    /// Against the real keyring of the desktop session; opt-in, because it
    /// writes (and removes) an item there and may show an unlock prompt.
    #[test]
    fn real_desktop_keyring_when_enabled() {
        if std::env::var_os("PHPIDE_TEST_KEYRING").is_none() {
            eprintln!("BLOCKED: PHPIDE_TEST_KEYRING not set; desktop keyring not checked");
            return;
        }
        let mut store = SecretServiceStore::connect().unwrap();
        let key = format!("phpide-test-{}", std::process::id());
        store.set(&key, "user:p@ss w0rd").unwrap();
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("user:p@ss w0rd"));
        store.delete(&key).unwrap();
        assert_eq!(store.get(&key).unwrap(), None);
    }
}
