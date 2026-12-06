//! The game logs in log4j XML; the UI wants one plain line per event.

use redlauncher_lib::logfmt::Log4j;

fn feed(lines: &[&str]) -> Vec<String> {
    let mut p = Log4j::default();
    lines.iter().filter_map(|l| p.push(l)).collect()
}

#[test]
fn a_one_line_message_becomes_one_plain_line() {
    let out = feed(&[
        r#"  <log4j:Event logger="ModernFix" timestamp="1796518339899" level="WARN" thread="Render thread">"#,
        r#"    <log4j:Message><![CDATA[Total time to load game was 2.3 seconds]]></log4j:Message>"#,
        r#"  </log4j:Event>"#,
    ]);
    assert_eq!(
        out,
        ["[WARN] ModernFix: Total time to load game was 2.3 seconds"]
    );
}

#[test]
fn a_throwable_is_kept_under_its_message() {
    let out = feed(&[
        r#"  <log4j:Event logger="rprenames" timestamp="1" level="ERROR" thread="Worker-Main-6">"#,
        r#"    <log4j:Message><![CDATA[Something went wrong]]></log4j:Message>"#,
        r#"    <log4j:Throwable><![CDATA[net.minecraft.IdentifierException: bad path"#,
        r#"  at knot//net.minecraft.resources.Identifier.assertValidPath(Identifier.java:282)"#,
        r#"]]></log4j:Throwable>"#,
        r#"  </log4j:Event>"#,
    ]);
    assert_eq!(out.len(), 1);
    assert!(out[0].starts_with("[ERROR] rprenames: Something went wrong\n"));
    assert!(out[0].contains("IdentifierException: bad path"));
    assert!(out[0].contains("Identifier.java:282"));
}

#[test]
fn a_multi_line_message_stays_in_one_event() {
    let out = feed(&[
        r#"<log4j:Event logger="a" timestamp="1" level="INFO" thread="t">"#,
        r#"<log4j:Message><![CDATA[first"#,
        r#"second]]></log4j:Message>"#,
        r#"</log4j:Event>"#,
    ]);
    assert_eq!(out, ["[INFO] a: first\nsecond"]);
}

#[test]
fn plain_lines_pass_through_and_xml_wrappers_are_dropped() {
    let out = feed(&[
        r#"<?xml version="1.0" encoding="UTF-8"?>"#,
        r#"<log4j:Events version="2.0" xmlns:log4j="http://logging.apache.org/log4j/2.0/events">"#,
        "Setting user: Redllamaaa_",
        "",
    ]);
    assert_eq!(out, ["Setting user: Redllamaaa_", ""]);
}
