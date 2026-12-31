use crate::css::{self, Css};
use crate::html::{self, Doc, FieldKind, Sheet};
use crate::layout::{Layout, What, layout};
use crate::url;
use std::string::{String, ToString};
use std::vec::Vec;

fn sheets(d: &Doc) -> Css {
    Css::new(d.sheets.iter().filter_map(|s| if let Sheet::Here(t) = s { Some(t.as_str()) } else { None }))
}

fn show(html: &str, w: i32) -> (Doc, Layout) {
    let d = Doc::parse(html, "https://nova.test/a/b.html");
    let l = layout(&d, &sheets(&d), w, 1, &[]);
    (d, l)
}

fn texts(l: &Layout) -> Vec<String> {
    l.items.iter().filter_map(|i| if let What::Text { text, .. } = &i.what { Some(text.trim().to_string()) } else { None }).collect()
}

fn at(l: &Layout, t: &str) -> nova_gfx::Rect {
    l.items.iter().find(|i| matches!(&i.what, What::Text { text, .. } if text.trim() == t)).unwrap_or_else(|| panic!("no '{t}' in {:?}", texts(l))).r
}

#[test]
fn addresses_are_put_together() {
    let b = "https://Nova.test/a/b.html?x=1#top";
    for (href, want) in [
        ("c.html", "https://nova.test/a/c.html"),
        ("../c", "https://nova.test/c"),
        ("../../../c/./d/", "https://nova.test/c/d/"),
        ("/x?y=z w", "https://nova.test/x?y=z%20w"),
        ("?q", "https://nova.test/a/b.html?q"),
        ("#end", "https://nova.test/a/b.html?x=1#end"),
        ("//other.org", "https://other.org/"),
        ("HTTP://Other.org/Ä", "http://other.org/%C3%84"),
        ("", "https://nova.test/a/b.html?x=1"),
        (".", "https://nova.test/a/"),
    ] {
        assert_eq!(url::join(b, href).as_deref(), Some(want), "{href}");
    }
    for bad in ["javascript:alert(1)", "mailto:a@b.c", "file:///etc", "https://a b/", "https:///x", "ftp://x/", "https://u:p@h/"] {
        assert_eq!(url::join(b, bad), None, "{bad}");
    }
}

#[test]
fn the_address_field_understands_words_and_addresses() {
    assert_eq!(url::typed("example.com").as_deref(), Some("https://example.com/"));
    assert_eq!(url::typed(" http://example.com/a b ").as_deref(), Some("http://example.com/a%20b"));
    assert_eq!(url::typed("10.0.2.2:8080/x").as_deref(), Some("http://10.0.2.2:8080/x"));
    assert_eq!(url::typed("localhost").as_deref(), Some("http://localhost/"));
    for words in ["rust language", "what is 3.5", "hello", "a.b c", "3.5"] {
        assert!(url::typed(words).unwrap().starts_with("https://html.duckduckgo.com/html/?q="), "{words}");
    }
    assert_eq!(url::typed("c++ & c#").as_deref(), Some("https://html.duckduckgo.com/html/?q=c%2B%2B+%26+c%23"));
    assert_eq!(url::typed("  "), None);
    assert_eq!(url::direct("https://duckduckgo.com/l/?uddg=https%3A%2F%2Fa.org%2Fx%3Fy&rut=1".into()), "https://a.org/x?y");
    assert_eq!(url::decode("a%20b+c%"), "a b c%");
    assert_eq!(url::data("data:image/png;base64,SGVsbG8h").as_deref(), Some(&b"Hello!"[..]));
}

#[test]
fn html_becomes_a_tree_however_untidy() {
    let d = Doc::parse("<!DOCTYPE html><title> A &amp; B\n</title><p>one<p>two <b>bold<i>both</b> x<ul><li>a<li>b</ul><br/>&eacute;&#8364;&#x41;&nope;<", "https://x.y/");
    assert_eq!(d.title, "A & B");
    let names: Vec<&str> = (0..d.nodes.len() as u32).map(|n| d.name(n)).filter(|n| !n.is_empty()).collect();
    assert_eq!(names, ["html", "title", "body", "p", "p", "b", "i", "ul", "li", "li", "br"]);
    assert_eq!(d.text_of(0), "onetwo boldboth xabé€A&nope;<");
    // A script's text is not a page, whatever it contains.
    let (_, l) = show("<script>if (a<b) document.write('<p>no</p>')</script><p>yes<style>p{color:red}</style>", 400);
    assert_eq!(texts(&l), ["yes"]);
    assert_eq!(html::text(b"caf\xe9 \x80", Some("ISO-8859-1")), "café €");
    assert_eq!(html::text("\u{feff}<meta charset=latin1>é".as_bytes(), None), "<meta charset=latin1>é");
}

#[test]
fn text_flows_into_lines_that_fit() {
    let (_, l) = show("<body style='margin:0'><p>The quick brown fox <b>jumps</b> over <a href='/dog'>the lazy dog</a>, and <i>again</i>.</p><pre>a  b\n  c</pre>", 200);
    let t = texts(&l);
    assert!(t.len() > 4 && t.contains(&"a  b".to_string()), "{t:?}");
    assert!(l.items.iter().all(|i| i.r.x >= 0 && i.r.right() <= 201), "{:?}", l.items);
    let link = l.items.iter().find(|i| i.link == 0).unwrap();
    assert!(matches!(&link.what, What::Text { under: true, .. }));
    // Down the page, never up.
    let ys: Vec<i32> = l.items.iter().map(|i| i.r.bottom()).collect();
    assert!(ys.windows(2).all(|w| w[1] + 12 >= w[0]), "{ys:?}");
}

#[test]
fn style_sheets_hide_colour_and_centre() {
    let (_, l) = show(
        "<style>:root{--c:#0a0} .x, #gone > p {display:none} h1.big{color:var(--c, red);text-align:center} @media (max-width:300px){h1{display:none}} \
         @media print{h1{display:none}} body{margin:0} .box{width:100px;margin:0 auto;background:rgb(10 20 30)} a:hover{display:none}</style>\
         <h1 class='big t'>Green</h1><p class=x>no</p><div id=gone><p>no</p><div><p>deep</p></div></div><div class=box>w</div>",
        500,
    );
    assert_eq!(texts(&l), ["Green", "deep", "w"]);
    let h = l.items.iter().find(|i| matches!(&i.what, What::Text { text, .. } if text == "Green")).unwrap();
    assert!(matches!(h.what, What::Text { color, .. } if color & 0xFF_FFFF == 0x00AA00));
    assert!((h.r.x + h.r.w / 2 - 250).abs() < 3);
    let b = l.items.iter().find(|i| matches!(i.what, What::Box { .. })).unwrap();
    assert_eq!((b.r.x, b.r.w), (200, 100));
    // Dark text on that dark box would be invisible, so it is not dark.
    assert!(matches!(l.items.last().unwrap().what, What::Text { color, .. } if color & 0xFF > 200));
}

#[test]
fn css_values() {
    assert_eq!(css::color("#fff").flatten().map(|c| c & 0xFF_FFFF), Some(0xFFFFFF));
    assert_eq!(css::color("hsl(120, 100%, 25%)").flatten().map(|c| c & 0xFF_FFFF), Some(0x007F00));
    assert_eq!(css::color("rgba(0,0,0,.02)"), Some(None));
    assert_eq!(css::color("blurple"), None);
    assert_eq!(css::length("1.5em"), Some(css::Len::Em(1500)));
    assert_eq!(css::length("calc(100% - 20px)"), Some(css::Len::Pct(100_000)));
    assert_eq!(css::length("12"), None);
}

#[test]
fn tables_and_flex_stand_side_by_side() {
    let (_, l) = show("<table><tr><td>a<td>b<td rowspan=2>c</tr><tr><td colspan=2>wide</tr><tr><td>d<td>e<td>f</table><p>after", 400);
    let (a, b, c, d, f) = (at(&l, "a"), at(&l, "b"), at(&l, "c"), at(&l, "d"), at(&l, "f"));
    assert!(a.y == b.y && b.y == c.y && a.x < b.x && b.x < c.x, "{a:?} {b:?} {c:?}");
    assert!(d.x == a.x && f.x == c.x && d.y > at(&l, "wide").y && at(&l, "after").y > d.y);
    let (_, l) = show("<div style='display:flex;justify-content:space-between'><b>left</b> <div>right</div></div><p>below", 400);
    assert!(at(&l, "left").y == at(&l, "right").y && at(&l, "right").right() > 370 && at(&l, "below").y > at(&l, "left").y);
    // Too narrow for both: below each other.
    let (_, l) = show("<div style='display:grid;grid-template-columns:1fr 1fr'><p>one</p><p>two</p></div>", 150);
    assert!(at(&l, "two").y > at(&l, "one").y);
    let (_, l) = show("<div style='display:grid;grid-template-columns:200px 1fr;gap:10px'><p>one</p><p>two</p></div>", 700);
    assert_eq!(at(&l, "two").x - at(&l, "one").x, 210);
}

#[test]
fn pictures_keep_their_shape() {
    let d = Doc::parse("<img src=a.png><img src=b.png width=100><img data-src=c.jpg src='data:image/gif;base64,AA' alt=C><img src=big.png>", "https://x.y/p/");
    assert_eq!(d.images.iter().map(|i| i.src.as_str()).collect::<Vec<_>>(), ["https://x.y/p/a.png", "https://x.y/p/b.png", "https://x.y/p/c.jpg", "https://x.y/p/big.png"]);
    let l = layout(&d, &Css::default(), 400, 1, &[Some((50, 20)), Some((200, 100)), None, Some((4000, 1000))]);
    let size: Vec<(i32, i32)> = l.items.iter().filter(|i| matches!(i.what, What::Image(_))).map(|i| (i.r.w, i.r.h)).collect();
    assert_eq!(size, [(50, 20), (100, 50), (368, 92)]);
    assert_eq!(texts(&l), ["C"]);
}

#[test]
fn forms_lead_somewhere() {
    let d = Doc::parse(
        "<form action='/find'><input name=q value='a b'><input type=hidden name=h value=1><input type=checkbox name=c><select name=s><option value=1>One<option selected>Two</select>\
         <input type=submit name=go value=Go></form><form method=post><input name=x></form><input name=lost><form action=/in><input type=password name=p></form>",
        "https://x.y/z?old#f",
    );
    assert_eq!(d.fields[3].options, [("1".into(), "One".into()), ("Two".into(), "Two".into())]);
    let now = |i: usize| (d.fields[i].value.clone(), d.fields[i].checked);
    assert_eq!(d.submit(0, &now).unwrap(), "https://x.y/find?q=a+b&h=1&s=Two");
    assert_eq!(d.submit(4, &now).unwrap(), "https://x.y/find?q=a+b&h=1&s=Two&go=Go");
    assert!(d.submit(5, &now).is_err() && d.submit(6, &now).is_err() && d.submit(7, &now).is_err());
    assert_eq!(d.fields[7].kind, FieldKind::Password);
}

#[test]
fn hostile_pages_only_look_bad() {
    let start = std::time::Instant::now();
    // Very deep, in ways that would overflow a stack, or take forever.
    for (open, n) in [("<div>", 70_000), ("<b><p>", 30_000), ("<table><tr><td>", 20_000), ("<div style='display:flex'>x", 20_000), ("<ul><li>", 30_000), ("<div style='margin:5px;border:1px solid'>", 20_000)] {
        let (_, l) = show(&open.repeat(n), 300);
        assert!(l.height >= 0);
        std::println!("{open} {:?}", start.elapsed());
    }
    show(&("<p>".to_string() + &"x".repeat(200_000)), 100);
    show(&("<style>".to_string() + &"a{b:c;".repeat(30_000) + "</style>x"), 100);
    show(&("<style>".to_string() + &"@media all{".repeat(3_000) + "</style>x"), 100);
    show("<style>:root{--a:var(--b);--b:var(--a) var(--a)} p{color:var(--a)}</style><p>x", 100);
    show("<table><tr><td colspan=999999999 rowspan=99999999>x</table><table width=-5><td width=999999999>", 100);
    // Random bytes from the characters that matter.
    let set: Vec<char> = "<>/='\" abtdpr!-&#;:{}.()@é\n\u{1F600}".chars().collect();
    let words = ["<td>", "</td>", "<table>", "</table>", "<style>", "</style>", "<p style='", "display:flex", "width:1e9px", "&#x", "<img src=x ", "<li>", "rowspan=3", "<select><option>", "calc(", "var(--"];
    let mut x = 0x1234_5678_9ABC_DEF1u64;
    for _ in 0..1500 {
        let mut s = String::new();
        for _ in 0..80 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            if x.is_multiple_of(3) { s.push_str(words[(x >> 9) as usize % words.len()]) } else { s.push(set[(x >> 9) as usize % set.len()]) }
        }
        let (d, l) = show(&s, 40 + (x >> 40) as i32 % 500);
        assert!(l.items.iter().all(|i| i.r.w >= 0 && i.r.h >= 0), "{s:?}");
        for i in 0..d.fields.len() {
            let _ = d.submit(i, &|i| (d.fields[i].value.clone(), true));
        }
    }
    std::println!("{:?}", start.elapsed());
}
