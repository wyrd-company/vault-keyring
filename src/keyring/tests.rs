use super::*;
use crate::store::memory::MemoryStore;

const LOGIN: &[(&str, &str)] = &[("service", "gh:_refreshable:github.com"), ("username", "alice")];
const OTHER: &[(&str, &str)] = &[("service", "docker"), ("username", "alice")];

fn attributes(pairs: &[(&str, &str)]) -> Attributes {
    pairs.iter().map(|(name, value)| ((*name).to_owned(), (*value).to_owned())).collect()
}

fn location(path: &str) -> StoreLocation {
    StoreLocation { mount: "kv".to_owned(), path: path.to_owned() }
}

fn new_item(pairs: &[(&str, &str)], secret: &str) -> NewItem {
    NewItem {
        label: "a login".to_owned(),
        attributes: attributes(pairs),
        secret: Secret::new(secret.as_bytes().to_vec()),
        content_type: "text/plain".to_owned(),
    }
}

/// A machine with a private store and Alice's shared one, and one program.
struct Machine {
    keyring: Keyring,
    private: MemoryStore,
    program: Caller,
}

impl Machine {
    fn new(shared: &MemoryStore) -> Machine {
        let private = MemoryStore::default();
        let rule = attributes(&[("service", "gh:_refreshable:*"), ("username", "alice")]);
        let keyring = Keyring::new(
            vec![Place::shared(Box::new(shared.clone()), &location("people/alice"), vec![rule])],
            Place::private(Box::new(private.clone()), &location("machines/sample")),
        );
        let program = Caller(":1.1".to_owned());
        keyring.connected(&program);
        Machine { keyring, private, program }
    }

    async fn save(&self, pairs: &[(&str, &str)], secret: &str) -> ItemRef {
        self.keyring.create(&self.program, new_item(pairs, secret), true).await.unwrap().item
    }

    async fn find(&self, pairs: &[(&str, &str)]) -> Option<ItemRef> {
        let mut found = self.keyring.search(&attributes(pairs)).await.unwrap();
        assert!(found.len() <= 1, "{found:?}");
        found.pop()
    }

    /// Finds an item and reads its secret, as every client does.
    async fn read(&self, pairs: &[(&str, &str)]) -> Option<String> {
        let item = self.find(pairs).await?;
        let item = self.keyring.read(&self.program, &item).await.unwrap();
        Some(String::from_utf8(item.secret.expose().to_vec()).unwrap())
    }

    /// Finds an item and deletes it, as every client does.
    async fn delete(&self, pairs: &[(&str, &str)]) -> Result<(), KeyringError> {
        let item = self.find(pairs).await.expect("there is an item to delete");
        self.keyring.delete(&self.program, &item).await
    }
}

fn is_changed(result: &Result<(), KeyringError>) -> bool {
    matches!(result, Err(KeyringError::Changed(_)))
}

#[tokio::test]
async fn a_login_saved_on_one_machine_is_found_renewed_and_signed_out_on_another() {
    let shared = MemoryStore::default();
    let (one, two) = (Machine::new(&shared), Machine::new(&shared));
    one.save(LOGIN, "first").await;
    assert_eq!(two.read(LOGIN).await.as_deref(), Some("first"));
    two.save(LOGIN, "renewed").await;
    assert_eq!(one.read(LOGIN).await.as_deref(), Some("renewed"));
    one.delete(LOGIN).await.unwrap();
    assert_eq!(two.read(LOGIN).await, None);
}

#[tokio::test]
async fn an_item_that_no_rule_matches_stays_on_its_machine() {
    let shared = MemoryStore::default();
    let (one, two) = (Machine::new(&shared), Machine::new(&shared));
    one.save(OTHER, "private").await;
    one.save(&[("service", "gh:_refreshable:github.com"), ("username", "bob")], "someone else's").await;
    assert_eq!(one.read(OTHER).await.as_deref(), Some("private"));
    assert_eq!(shared.list().await.unwrap(), Some(vec![]));
    assert_eq!(two.keyring.search(&Attributes::new()).await.unwrap(), vec![]);
}

// The login is lost when a machine deletes the version it did not read.

#[tokio::test]
async fn a_machine_that_read_an_old_login_cannot_delete_its_replacement() {
    let shared = MemoryStore::default();
    let (one, two) = (Machine::new(&shared), Machine::new(&shared));
    one.save(LOGIN, "first").await;
    two.read(LOGIN).await;
    one.save(LOGIN, "renewed").await;
    let refused = two.delete(LOGIN).await;
    assert!(is_changed(&refused), "{refused:?}");
    assert_eq!(two.read(LOGIN).await.as_deref(), Some("renewed"));
    // Having read the renewed login, it may sign out of it.
    two.delete(LOGIN).await.unwrap();
}

#[tokio::test]
async fn a_renewal_brings_back_a_login_that_was_cleaned_up_just_before() {
    let shared = MemoryStore::default();
    let (one, two) = (Machine::new(&shared), Machine::new(&shared));
    one.save(LOGIN, "first").await;
    one.read(LOGIN).await;
    two.read(LOGIN).await;
    two.delete(LOGIN).await.unwrap();
    one.save(LOGIN, "renewed").await;
    assert_eq!(two.read(LOGIN).await.as_deref(), Some("renewed"));
}

#[tokio::test]
async fn a_program_can_delete_what_it_wrote_and_what_it_never_read() {
    let shared = MemoryStore::default();
    let (one, two) = (Machine::new(&shared), Machine::new(&shared));
    one.save(LOGIN, "first").await;
    one.delete(LOGIN).await.unwrap();
    one.save(LOGIN, "second").await;
    two.delete(LOGIN).await.unwrap();
    assert_eq!(one.read(LOGIN).await, None);
}

#[tokio::test]
async fn a_read_by_another_program_on_the_same_machine_does_not_count() {
    let shared = MemoryStore::default();
    let (one, two) = (Machine::new(&shared), Machine::new(&shared));
    one.save(LOGIN, "first").await;
    two.read(LOGIN).await;
    one.save(LOGIN, "renewed").await;
    let neighbour = Caller(":1.2".to_owned());
    two.keyring.connected(&neighbour);
    let item = two.find(LOGIN).await.unwrap();
    two.keyring.read(&neighbour, &item).await.unwrap();
    assert!(is_changed(&two.delete(LOGIN).await));
    two.keyring.delete(&neighbour, &item).await.unwrap();
}

#[tokio::test]
async fn a_search_and_a_look_at_the_label_do_not_count_as_a_read() {
    let shared = MemoryStore::default();
    let (one, two) = (Machine::new(&shared), Machine::new(&shared));
    one.save(LOGIN, "first").await;
    two.read(LOGIN).await;
    one.save(LOGIN, "renewed").await;
    let item = two.find(LOGIN).await.unwrap();
    two.keyring.get(&item).await.unwrap();
    assert!(is_changed(&two.keyring.delete(&two.program, &item).await));
}

#[tokio::test]
async fn a_caller_that_left_is_forgotten_even_when_an_answer_to_it_comes_late() {
    let shared = MemoryStore::default();
    let machine = Machine::new(&shared);
    machine.save(LOGIN, "first").await;
    assert!(machine.keyring.is_remembering());
    machine.keyring.disconnected(&machine.program);
    assert!(!machine.keyring.is_remembering());
    machine.read(LOGIN).await;
    assert!(!machine.keyring.is_remembering());
}

#[tokio::test]
async fn two_machines_that_create_the_same_item_at_once_make_one() {
    let shared = MemoryStore::default();
    let (one, two) = (Machine::new(&shared), Machine::new(&shared));
    // Both read that there is no item before either writes.
    let (first, second) = tokio::join!(
        one.keyring.create(&one.program, new_item(LOGIN, "one"), true),
        two.keyring.create(&two.program, new_item(LOGIN, "two"), true)
    );
    // One of them, whichever was second, found the other's item and wrote again.
    let last = match (first.unwrap().replaced, second.unwrap().replaced) {
        (true, false) => "one",
        (false, true) => "two",
        both => panic!("neither or both wrote again: {both:?}"),
    };
    assert_eq!(one.read(LOGIN).await.as_deref(), Some(last));
    assert_eq!(one.keyring.search(&Attributes::new()).await.unwrap().len(), 1);
}

#[tokio::test]
async fn a_shared_store_that_is_not_granted_supplies_nothing_and_its_items_stay_private() {
    let shared = MemoryStore::default();
    let member = Machine::new(&shared);
    let outsider = Machine::new(&shared.not_granted());
    member.save(LOGIN, "shared").await;
    assert_eq!(outsider.read(LOGIN).await, None);
    outsider.save(LOGIN, "own").await;
    assert_eq!(outsider.read(LOGIN).await.as_deref(), Some("own"));
    assert_eq!(member.read(LOGIN).await.as_deref(), Some("shared"));
    outsider.delete(LOGIN).await.unwrap();
    assert_eq!(member.read(LOGIN).await.as_deref(), Some("shared"));
}

#[tokio::test]
async fn a_private_login_from_before_the_shared_store_is_never_served() {
    let shared = MemoryStore::default();
    let machine = Machine::new(&shared);
    let old = new_item(LOGIN, "old");
    let id = ItemId::of(&old.attributes);
    machine.private.plant(id.clone(), item(old));
    let by_path = ItemRef { place: 1, id };
    assert_eq!(machine.read(LOGIN).await, None);
    assert!(matches!(machine.keyring.read(&machine.program, &by_path).await, Err(KeyringError::Missing(_))));
    machine.save(LOGIN, "new").await;
    machine.delete(LOGIN).await.unwrap();
    assert_eq!(machine.read(LOGIN).await, None);
}

fn item(new: NewItem) -> Item {
    Item { label: new.label, attributes: new.attributes, secret: new.secret, content_type: new.content_type, created: 1, modified: 1 }
}

#[tokio::test]
async fn a_shared_store_supplies_only_the_items_its_rules_name() {
    let shared = MemoryStore::default();
    let machine = Machine::new(&shared);
    let planted = item(new_item(OTHER, "planted"));
    shared.plant(planted.id(), planted.clone());
    // One under a name that is not its own, which would be a second copy.
    shared.plant(ItemId::of(&attributes(&[("a", "b")])), item(new_item(LOGIN, "misnamed")));
    assert_eq!(machine.keyring.search(&Attributes::new()).await.unwrap(), vec![]);
    let by_path = ItemRef { place: 0, id: planted.id() };
    assert!(matches!(machine.keyring.get(&by_path).await, Err(KeyringError::Missing(_))));
    assert!(matches!(machine.keyring.delete(&machine.program, &by_path).await, Err(KeyringError::Missing(_))));
}

#[tokio::test]
async fn an_unreachable_store_is_an_error_and_never_an_absent_item() {
    let shared = MemoryStore::default();
    let machine = Machine::new(&shared);
    let item = machine.save(LOGIN, "first").await;
    for store in [&shared, &machine.private] {
        store.set_unreachable(true);
        assert!(matches!(machine.keyring.search(&attributes(LOGIN)).await, Err(KeyringError::Store(StoreError::Failed(_)))));
        store.set_unreachable(false);
    }
    shared.set_unreachable(true);
    let new = machine.keyring.create(&machine.program, new_item(LOGIN, "x"), true).await;
    assert!(matches!(new, Err(KeyringError::Store(StoreError::Failed(_)))), "{new:?}");
    assert_eq!(machine.private.list().await.unwrap(), Some(vec![]));
    assert!(matches!(machine.keyring.delete(&machine.program, &item).await, Err(KeyringError::Store(_))));
}

#[tokio::test]
async fn a_private_store_that_is_not_granted_is_an_error() {
    let store = MemoryStore::default().not_granted();
    let keyring = Keyring::new(vec![], Place::private(Box::new(store), &location("machines/sample")));
    assert!(matches!(keyring.search(&Attributes::new()).await, Err(KeyringError::Store(StoreError::Denied(_)))));
}

#[tokio::test]
async fn an_existing_item_is_replaced_only_when_asked() {
    let machine = Machine::new(&MemoryStore::default());
    let first = machine.keyring.create(&machine.program, new_item(OTHER, "first"), false).await.unwrap();
    assert!(!first.replaced);
    let refused = machine.keyring.create(&machine.program, new_item(OTHER, "second"), false).await;
    assert!(matches!(refused, Err(KeyringError::Exists(_))));
    let second = machine.keyring.create(&machine.program, new_item(OTHER, "second"), true).await.unwrap();
    assert_eq!(second, Created { item: first.item, replaced: true });
}

#[tokio::test]
async fn an_update_keeps_what_it_does_not_change_and_needs_an_item() {
    let machine = Machine::new(&MemoryStore::default());
    let saved = machine.save(OTHER, "first").await;
    machine.keyring.update(&machine.program, &saved, |item| item.secret = Secret::new(b"second".to_vec())).await.unwrap();
    let item = machine.keyring.get(&saved).await.unwrap();
    assert_eq!((item.label.as_str(), item.secret.expose()), ("a login", &b"second"[..]));
    machine.delete(OTHER).await.unwrap();
    let missing = machine.keyring.update(&machine.program, &saved, |_| ()).await;
    assert!(matches!(missing, Err(KeyringError::Missing(_))));
}

#[tokio::test]
async fn a_name_leads_back_to_its_item_in_a_new_process() {
    let shared = MemoryStore::default();
    let (one, two) = (Machine::new(&shared), Machine::new(&shared));
    let item = one.save(LOGIN, "first").await;
    let name = one.keyring.name(&item);
    assert_eq!(two.keyring.parse_name(&name), Some(item));
    for unknown in ["", "s", "s00000000_i0", &name.replace("_i", "_x"), &format!("s00000000{}", &name[9..])] {
        assert_eq!(two.keyring.parse_name(unknown), None, "{unknown}");
    }
}

#[test]
fn a_star_matches_any_text_and_the_rest_matches_itself() {
    for (pattern, text) in [("*", ""), ("a*", "a"), ("a*c", "abbc"), ("*b*", "abc"), ("a*b*c", "a-b-b-c"), ("a", "a"), ("*:*", "x:y:z")] {
        assert!(pattern_matches(pattern, text), "{pattern} {text}");
    }
    for (pattern, text) in [("a", "ab"), ("a*c", "ab"), ("ab*bc", "abc"), ("*b*", "ac"), ("", "a"), ("A*", "a")] {
        assert!(!pattern_matches(pattern, text), "{pattern} {text}");
    }
}

#[tokio::test]
async fn a_caller_that_leaves_while_its_delete_is_under_way_deletes_nothing() {
    let shared = MemoryStore::default();
    let (one, two) = (Machine::new(&shared), Machine::new(&shared));
    let item = one.save(LOGIN, "first").await;
    two.read(LOGIN).await;
    one.save(LOGIN, "renewed").await;
    // The store gives way in the middle of the delete.
    let (deleted, ()) = tokio::join!(two.keyring.delete(&two.program, &item), async { two.keyring.disconnected(&two.program) });
    assert!(matches!(deleted, Err(KeyringError::CallerGone(_))), "{deleted:?}");
    assert_eq!(one.read(LOGIN).await.as_deref(), Some("renewed"));
}

#[tokio::test]
async fn a_batch_that_fails_counts_as_no_read_of_any_item() {
    let shared = MemoryStore::default();
    let (one, two) = (Machine::new(&shared), Machine::new(&shared));
    let login = one.save(LOGIN, "first").await;
    let other = two.save(OTHER, "other").await;
    two.read(LOGIN).await;
    one.save(LOGIN, "renewed").await;
    two.private.set_unreadable(other.id.clone());
    two.keyring.read_all(&two.program, vec![login.clone(), other]).await.unwrap_err();
    assert!(is_changed(&two.keyring.delete(&two.program, &login).await));
    // One that succeeds counts, and leaves out what does not exist.
    let missing = ItemRef { place: 0, id: ItemId::of(&attributes(&[("a", "b")])) };
    assert_eq!(two.keyring.read_all(&two.program, vec![login.clone(), missing]).await.unwrap().len(), 1);
    two.keyring.delete(&two.program, &login).await.unwrap();
}
