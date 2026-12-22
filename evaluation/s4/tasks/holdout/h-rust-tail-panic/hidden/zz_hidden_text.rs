use whim::text::{clip, head, tail};

#[test]
fn tail_respects_char_boundaries() {
    let s = "ログ行: エラーが発生しました 🚀🚀🚀 end";
    for max in 0..=s.len() + 2 {
        let t = tail(s, max);
        assert!(t.len() <= max.max(0) || max >= s.len());
        assert!(s.ends_with(t));
    }
    assert_eq!(tail("abc", 2), "bc");
    assert_eq!(tail("abc", 10), "abc");
}

#[test]
fn head_and_clip_still_work() {
    let s = "héllo wörld 🚀";
    for max in 0..=s.len() + 2 {
        assert!(s.starts_with(head(s, max)));
        let _ = clip(s, max);
    }
}
