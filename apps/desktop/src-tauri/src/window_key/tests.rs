use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<String>>,
    fail: Mutex<Option<KeyFail>>,
    prev: Mutex<PrevApp>,
}
impl KeyDriver for Fake {
    fn grab(&self, label: &str) -> Result<PrevApp, KeyFail> {
        self.calls.lock().unwrap().push(format!("grab:{label}"));
        if let Some(f) = *self.fail.lock().unwrap() {
            return Err(f);
        }
        Ok(*self.prev.lock().unwrap())
    }
    fn give_back(&self, label: &str, prev: PrevApp) {
        self.calls
            .lock()
            .unwrap()
            .push(format!("back:{label}:{prev:?}"));
    }
}

fn svc(fake: &Arc<Fake>) -> (WindowKeyService, Arc<AtomicBool>, Arc<AtomicUsize>) {
    let held = Arc::new(AtomicBool::new(false));
    let n = Arc::new(AtomicUsize::new(0));
    let (h, c) = (held.clone(), n.clone());
    let s = WindowKeyService::new(
        fake.clone(),
        Arc::new(move |k| {
            h.store(k, Ordering::SeqCst);
            c.fetch_add(1, Ordering::SeqCst);
        }),
    );
    (s, held, n)
}

#[test]
fn request_grabs_once_and_is_idempotent_without_rerecording_previous_app() {
    let f = Arc::new(Fake::default());
    *f.prev.lock().unwrap() = Some(4242);
    let (s, _, _) = svc(&f);
    let a = s.request("main");
    assert!(a.dto.key && a.changed && a.dto.reason.is_none());
    // 再次请求：幂等，不再调驱动（否则会把“前台=本应用”记成要归还的对象）
    let b = s.request("main");
    assert!(b.dto.key && !b.changed);
    assert_eq!(f.calls.lock().unwrap().as_slice(), ["grab:main"]);
    // 归还时把取键前的应用交给驱动
    let r = s.release("main");
    assert!(!r.dto.key && r.changed);
    assert_eq!(f.calls.lock().unwrap()[1], "back:main:Some(4242)");
    // 重复归还 = 空操作
    let r2 = s.release("main");
    assert!(!r2.changed);
    assert_eq!(f.calls.lock().unwrap().len(), 2);
}

#[test]
fn failures_report_reason_and_do_not_change_state() {
    let f = Arc::new(Fake::default());
    let (s, _, _) = svc(&f);
    for (fail, reason) in [
        (KeyFail::NoActivationPolicy, "no_activation_policy"),
        (KeyFail::WindowMissing, "window_missing"),
        (KeyFail::Timeout, "timeout"),
    ] {
        *f.fail.lock().unwrap() = Some(fail);
        let o = s.request("wizard");
        assert!(!o.dto.key && !o.changed);
        assert_eq!(o.dto.reason.as_deref(), Some(reason));
        assert!(!s.is_held("wizard"));
    }
    // 失败后恢复可再次取键
    *f.fail.lock().unwrap() = None;
    assert!(s.request("wizard").dto.key);
}

#[test]
fn unknown_labels_cannot_take_the_keyboard() {
    let f = Arc::new(Fake::default());
    let (s, _, _) = svc(&f);
    for l in ["nope", ""] {
        let o = s.request(l);
        assert!(!o.dto.key);
        assert_eq!(o.dto.reason.as_deref(), Some("window_missing"));
    }
    assert!(
        f.calls.lock().unwrap().is_empty(),
        "不允许的 label 不得触达原生层"
    );
}

#[test]
fn overlay_hook_fires_only_for_overlay_and_only_on_change() {
    let f = Arc::new(Fake::default());
    let (s, held, n) = svc(&f);
    s.request("main");
    assert_eq!(n.load(Ordering::SeqCst), 0);
    s.request("overlay");
    s.request("overlay"); // 幂等，不重复通知
    assert!(held.load(Ordering::SeqCst));
    assert_eq!(n.load(Ordering::SeqCst), 1);
    s.release("overlay");
    assert!(!held.load(Ordering::SeqCst));
    assert_eq!(n.load(Ordering::SeqCst), 2);
    s.release("overlay");
    assert_eq!(n.load(Ordering::SeqCst), 2);
}

#[test]
fn forget_clears_registry_and_notifies_overlay_without_native_call() {
    let f = Arc::new(Fake::default());
    let (s, held, _) = svc(&f);
    s.request("overlay");
    assert!(s.forget("overlay"));
    assert!(!held.load(Ordering::SeqCst));
    assert!(!s.is_held("overlay"));
    assert_eq!(f.calls.lock().unwrap().len(), 1, "forget 不触发 give_back");
    assert!(!s.forget("overlay"));
}

#[test]
fn dto_serializes_without_reason_when_absent() {
    let d = WindowKeyDto {
        label: "main".into(),
        key: true,
        reason: None,
    };
    assert_eq!(
        serde_json::to_string(&d).unwrap(),
        r#"{"label":"main","key":true}"#
    );
}
