//! `style` lines, as draw.py parse_style (tests/test_skydive_style.py on the
//! Python side checks the same lines and reasons).

use freefall_lines::commands::{Parsed, format_command, parse_line};

fn parse(l: &str) -> Option<Parsed> {
    parse_line(l, None, None, 0, None, false)
}

#[test]
fn style_lines_parse_to_the_canonical_line() {
    let Some(Parsed::Command(c)) = parse("style background=Indigo text=white pointer=slow size=large") else {
        panic!("not a command");
    };
    assert_eq!(c.verb, "style");
    assert_eq!(c.raw, "style text=white background=indigo size=large pointer=slow");
    assert_eq!(
        c.source.as_deref(),
        Some("style background=Indigo text=white pointer=slow size=large")
    );
    assert_eq!(format_command(&c), c.raw);
    let Some(Parsed::Command(c)) = parse("style bg=black speed=fast") else {
        panic!("not a command");
    };
    assert_eq!(c.raw, "style background=black pointer=fast");
}

#[test]
fn bad_style_lines_are_refused_with_the_python_reasons() {
    for (line, reason) in [
        ("style", "style needs text=, background=, size= or pointer="),
        (
            "style text=chartreuse",
            "style text must be one of red, orange, yellow, green, mint, teal, cyan, blue, indigo, purple, pink, brown, gray, white, black",
        ),
        (
            "style font=big",
            "unknown style option 'font': text, background, size or pointer",
        ),
        (
            "style white",
            "style takes key=value options: style text=white background=indigo",
        ),
        (
            "style text=white background=white",
            "style text and background must differ",
        ),
    ] {
        match parse(line) {
            Some(Parsed::Rejected(r)) => assert_eq!(r.reason, reason, "{line}"),
            other => panic!("{line}: {other:?}"),
        }
    }
    assert_eq!(parse("Style the heading in bold"), None);
    assert!(matches!(parse("ink style text=white"), Some(Parsed::Rejected(_))));
}
