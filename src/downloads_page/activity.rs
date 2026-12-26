use std::collections::HashSet;
#[derive(Default)]
pub(super) struct Completions(Option<HashSet<String>>);
impl Completions {
    pub(super) fn observe<'a>(
        &mut self,
        finished: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> Option<&'a str> {
        let baseline = self.0.is_none();
        let seen = self.0.get_or_insert_default();
        let mut latest = None;
        for (hash, name) in finished {
            if !seen.contains(hash) {
                seen.insert(hash.to_owned());
                if !baseline {
                    latest = Some(name);
                }
            }
        }
        latest
    }
}
#[test]
fn empty_baseline_then_completion() {
    let mut tracker = Completions::default();
    assert_eq!(tracker.observe([]), None);
    assert_eq!(tracker.observe([("hash", "new")]), Some("new"));
    assert_eq!(tracker.observe([("hash", "new")]), None);
    assert_eq!(Completions::default().observe([("hash", "old")]), None);
}
