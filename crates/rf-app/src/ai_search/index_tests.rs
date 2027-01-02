use super::*;
use std::cell::Cell;
use std::sync::atomic::AtomicUsize;

static NEXT: AtomicUsize = AtomicUsize::new(0);
static TEST: parking_lot::Mutex<()> = parking_lot::Mutex::new(());

struct Sample(PathBuf);
impl Drop for Sample {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

impl Sample {
    fn new() -> Self {
        let name = format!(
            "rustyfiles-document-test-{}-{}-{}",
            std::process::id(),
            SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_nanos(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        );
        let dir = std::env::temp_dir().join(name);
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("scope")).unwrap();
        Self(dir)
    }
    fn root(&self) -> PathBuf {
        self.0.join("scope")
    }
    fn cache(&self) -> PathBuf {
        self.0.join(format!("{}.idx", "1".repeat(64)))
    }
    fn run(&self, q: &str, e: Option<&dyn Encoder>) -> Results {
        search(&self.root(), &self.cache(), q, vec![], e, &Control::default()).unwrap()
    }
}

struct Model(&'static str, Cell<usize>);

impl Encoder for Model {
    fn id(&self) -> &str {
        self.0
    }
    fn encode(&self, texts: &[&str]) -> Option<Vec<Vec<f32>>> {
        self.1.set(self.1.get() + texts.len());
        Some(texts.iter().map(|s| if s.contains("termination") || s.contains("owe") { vec![1., 0.] } else { vec![0., 1.] }).collect())
    }
}

#[test]
fn meaning_outweighs_a_keyword_and_a_new_model_replaces_incompatible_vectors() {
    let _serial = TEST.lock();
    let sample = Sample::new();
    let query = "What will I owe if I cancel early?";
    fs::write(sample.root().join("A.txt"), "Premature termination incurs two monthly payments.").unwrap();
    fs::write(sample.root().join("B.md"), "Cancel early to remove the meeting.").unwrap();
    fs::write(sample.0.join("private.txt"), query).unwrap();
    let first = Model("local/rev1", Cell::new(0));
    let results = sample.run(query, Some(&first));
    assert_eq!(results.count, 2);
    assert_eq!(results.hits[0].path, sample.root().join("A.txt"));
    assert_eq!(first.1.get(), 3);
    sample.run(query, Some(&first));
    assert_eq!(first.1.get(), 4, "only the query is embedded again");
    assert!(sample.run("payments", None).hits[0].excerpt.contains("two monthly"));
    assert_eq!(first.1.get(), 4);
    let second = Model("local/rev2", Cell::new(0));
    sample.run(query, Some(&second));
    assert_eq!(second.1.get(), 3);
    assert_eq!(load(&sample.cache()).unwrap().encoder, "local/rev2");
    assert!(cosine(&[1., 2.], &[1.]).is_none());
    assert!(cosine(&[0.], &[0.]).is_none());
}

#[test]
fn edited_moved_and_removed_documents_do_not_leave_stale_results() {
    let _serial = TEST.lock();
    let sample = Sample::new();
    let path = sample.root().join("C.txt");
    fs::write(&path, "JUNIPER742").unwrap();
    let hit = sample.run("juniper742", None).hits.pop().unwrap();
    let bytes = fs::read(sample.cache()).unwrap();
    assert!(!bytes.windows(10).any(|b| b == b"JUNIPER742"));
    fs::write(&path, "MAPLE316").unwrap();
    assert!(!hit.accessible());
    assert!(sample.run("juniper742", None).hits.is_empty());
    let new = sample.root().join("D.txt");
    fs::rename(&path, &new).unwrap();
    assert_eq!(sample.run("MAPLE316", None).hits[0].path, new);
    fs::rename(&new, sample.0.join("out.txt")).unwrap();
    assert!(sample.run("MAPLE316", None).hits.is_empty());
    assert!(load(&sample.cache()).unwrap().files.is_empty());
    clear(&sample.cache()).unwrap();
    assert!(!sample.cache().exists());
}

#[test]
fn an_interruption_or_broken_cache_does_not_remove_originals() {
    let _serial = TEST.lock();
    let sample = Sample::new();
    let path = sample.root().join("C.md");
    fs::write(&path, "Four hundred").unwrap();
    fs::write(sample.cache(), b"invalid").unwrap();
    let control = Control::default();
    control.stopped.store(true, Ordering::Relaxed);
    assert!(search(&sample.root(), &sample.cache(), "four", vec![], None, &control).is_err());
    assert_eq!(sample.run("four", None).count, 1);
    clear_all(&sample.cache()).unwrap();
    assert!(!sample.cache().exists());
    assert_eq!(fs::read_to_string(path).unwrap(), "Four hundred");
}

#[test]
fn the_best_matching_page_is_shown_once_even_when_a_document_has_many_passages() {
    let stamp = SystemTime::now();
    let doc = Document {
        revision: Revision { len: 0, created: stamp, changed: stamp },
        parts: vec![Passage::new("Tracking details".into(), Some(1)), Passage::new("Tracking number 57286".into(), Some(2))],
    };
    let q = Query { original: "57286".into(), words: vec![], related: vec!["tracking".into()], vector: vec![] };
    assert_eq!(q.rank(Path::new("file.pdf"), &doc).unwrap().page, Some(2));
}
