use super::*;
use std::io::Cursor;

const MAX: usize = MAX_XML_TOKEN_BYTES;

/// Returns at most `chunk` bytes per read so tokens straddle many buffer refills.
struct Chunked {
    data: Vec<u8>,
    at: usize,
    chunk: usize,
}
impl Read for Chunked {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let count = self.chunk.min(out.len()).min(self.data.len() - self.at);
        out[..count].copy_from_slice(&self.data[self.at..self.at + count]);
        self.at += count;
        Ok(count)
    }
}

#[derive(Debug)]
enum End {
    Eof,
    Err(String),
}

/// Event kind and payload length, as emitted by quick-xml (without `<`/`>` etc.).
fn describe(event: &Event<'_>) -> String {
    match event {
        Event::Start(e) => format!("Start:{}", e.len()),
        Event::Empty(e) => format!("Empty:{}", e.len()),
        Event::End(e) => format!("End:{}", e.len()),
        Event::Text(e) => format!("Text:{}", e.len()),
        Event::CData(e) => format!("CData:{}", e.len()),
        Event::Comment(e) => format!("Comment:{}", e.len()),
        Event::PI(e) => format!("PI:{}", e.len()),
        Event::GeneralRef(e) => format!("Ref:{}", e.len()),
        other => format!("{other:?}"),
    }
}

fn run<R: Read>(input: R, limit: u64) -> (Vec<String>, End) {
    let mut reader = XmlReader::new(input, limit);
    let mut buf = Vec::new();
    let mut events = Vec::new();
    loop {
        buf.clear();
        match reader.read_event_into(&mut buf) {
            Ok(Event::Eof) => return (events, End::Eof),
            Ok(event) => events.push(describe(&event)),
            Err(error) => return (events, End::Err(error)),
        }
    }
}

/// Runs the input both from a cursor (large buffered chunks) and in small chunks.
fn run_both(xml: &[u8], limit: u64, chunk: usize) -> (Vec<String>, End) {
    let whole = run(Cursor::new(xml.to_vec()), limit);
    let chunked = run(
        Chunked {
            data: xml.to_vec(),
            at: 0,
            chunk,
        },
        limit,
    );
    assert_eq!(whole.0, chunked.0, "chunking changed the events");
    assert_eq!(
        matches!(whole.1, End::Eof),
        matches!(chunked.1, End::Eof),
        "chunking changed the outcome: {:?} vs {:?}",
        whole.1,
        chunked.1
    );
    whole
}

fn accepted(xml: &[u8], limit: u64) -> Vec<String> {
    match run_both(xml, limit, 1) {
        (events, End::Eof) => events,
        (events, End::Err(error)) => panic!("rejected after {events:?}: {error}"),
    }
}

fn rejected(xml: &[u8], limit: u64) -> (Vec<String>, String) {
    match run_both(xml, limit, 1) {
        (events, End::Err(error)) => (events, error),
        (events, End::Eof) => panic!("accepted: {events:?}"),
    }
}

fn limit_error(xml: &[u8], limit: u64) -> Vec<String> {
    let (events, error) = rejected(xml, limit);
    assert!(error.contains("limit"), "{error}");
    events
}

#[test]
fn total_budget_accepts_input_ending_exactly_at_the_limit() {
    assert!(accepted(b"", 0).is_empty());
    assert_eq!(accepted(b"<a/>", 4), ["Empty:1"]);
    assert_eq!(accepted(b"<a/>", 5), ["Empty:1"]);
    assert_eq!(accepted(b"<a>x</a>", 8), ["Start:1", "Text:1", "End:1"]);
    // The trailing text token ends at EOF and must be emitted completely.
    assert_eq!(accepted(b"<a/>x", 5), ["Empty:1", "Text:1"]);
    let xml = b"<?xml version=\"1.0\"?><a b=\"1\"><!--c--><![CDATA[d]]>e&amp;f<g/></a>";
    let all = accepted(xml, xml.len() as u64);
    assert_eq!(all, accepted(xml, u64::MAX));
    assert_eq!(all.len(), 9, "{all:?}");
    assert_eq!(all.last().map(String::as_str), Some("End:1"));
}

#[test]
fn total_budget_rejects_input_beyond_the_limit() {
    assert!(limit_error(b" ", 0).is_empty());
    assert!(limit_error(b"<a/>", 3).is_empty());
    let xml = b"<?xml version=\"1.0\"?><a b=\"1\"><!--c--><![CDATA[d]]>e&amp;f<g/></a>";
    limit_error(xml, xml.len() as u64 - 1);
    // Complete XML followed by more data must not be silently truncated.
    assert_eq!(limit_error(b"<a/><b/>", 4), ["Empty:1"]);
    assert_eq!(limit_error(b"<a/> ", 4), ["Empty:1"]);
    assert_eq!(limit_error(b"<a>x</a>", 4), ["Start:1"]);
    // A text token cut by the budget is an error, not a shorter text event.
    assert_eq!(limit_error(b"<a/>xy", 5), ["Empty:1"]);
}

/// One token of exactly `len` input bytes (from its first to its last byte) per case.
/// quick-xml consumes a tag from `<` through `>`, a reference from `&` through `;`,
/// and text up to, but excluding, the next `<`/`&`; the payload in the event is shorter.
fn token_documents(len: usize) -> Vec<(&'static str, Vec<u8>, String)> {
    let fill = |n: usize, byte: u8| vec![byte; n];
    let wrap = |parts: &[&[u8]]| parts.concat();
    vec![
        (
            "start tag",
            wrap(&[b"<a b=\"", &fill(len - 8, b'x'), b"\"></a>"]),
            format!("Start:{}", len - 2),
        ),
        (
            "empty tag",
            wrap(&[b"<a b=\"", &fill(len - 9, b'x'), b"\"/>"]),
            format!("Empty:{}", len - 3),
        ),
        (
            "end tag",
            wrap(&[b"<a></a", &fill(len - 4, b' '), b">"]),
            "End:1".into(),
        ),
        (
            "text before markup",
            wrap(&[b"<a>", &fill(len, b'x'), b"</a>"]),
            format!("Text:{len}"),
        ),
        (
            "text before reference",
            wrap(&[b"<a>", &fill(len, b'x'), b"&amp;</a>"]),
            format!("Text:{len}"),
        ),
        (
            "text at EOF",
            wrap(&[b"<a/>", &fill(len, b'x')]),
            format!("Text:{len}"),
        ),
        (
            "CDATA",
            wrap(&[b"<a><![CDATA[", &fill(len - 12, b'x'), b"]]></a>"]),
            format!("CData:{}", len - 12),
        ),
        (
            "comment",
            wrap(&[b"<!--", &fill(len - 7, b'x'), b"--><a/>"]),
            format!("Comment:{}", len - 7),
        ),
        (
            "processing instruction",
            wrap(&[b"<?p ", &fill(len - 6, b'x'), b"?><a/>"]),
            format!("PI:{}", len - 4),
        ),
        (
            "general reference",
            wrap(&[b"<a>&", &fill(len - 2, b'x'), b";</a>"]),
            format!("Ref:{}", len - 2),
        ),
    ]
}

#[test]
fn token_budget_accepts_tokens_up_to_exactly_the_limit() {
    for len in [MAX - 1, MAX] {
        for (kind, xml, expected) in token_documents(len) {
            let (events, end) = run_both(&xml, u64::MAX, 4093);
            assert!(matches!(end, End::Eof), "{kind} of {len} bytes: {end:?}");
            assert!(events.contains(&expected), "{kind}: {events:?}");
        }
    }
}

#[test]
fn token_budget_rejects_tokens_beyond_the_limit() {
    for (kind, xml, expected) in token_documents(MAX + 1) {
        let (events, end) = run_both(&xml, u64::MAX, 4093);
        match end {
            End::Err(error) => assert!(error.contains("limit"), "{kind}: {error}"),
            End::Eof => panic!("{kind} of {} bytes accepted", MAX + 1),
        }
        assert!(!events.contains(&expected), "{kind}: {events:?}");
    }
}

#[test]
fn token_budget_is_reset_per_event_not_carried_across_tokens() {
    let text = vec![b'x'; MAX];
    let xml = [b"<a>".as_slice(), &text, b"<b/>", &text, b"</a>"].concat();
    let events = accepted(&xml, u64::MAX);
    assert_eq!(
        events,
        [
            "Start:1",
            &format!("Text:{MAX}"),
            "Empty:1",
            &format!("Text:{MAX}"),
            "End:1"
        ]
    );
}

#[test]
fn token_and_total_budget_exhausted_together() {
    let xml = [b"<a/>".as_slice(), &vec![b'x'; MAX]].concat();
    let limit = xml.len() as u64;
    assert_eq!(
        run_both(&xml, limit, 4093).0,
        ["Empty:1", &format!("Text:{MAX}")]
    );
    assert!(matches!(run_both(&xml, limit, 4093).1, End::Eof));
    for extra in [b"x".as_slice(), b"<b/>"] {
        let longer = [xml.as_slice(), extra].concat();
        match run_both(&longer, limit, 4093).1 {
            End::Err(error) => assert!(error.contains("limit"), "{error}"),
            End::Eof => panic!("input beyond both budgets accepted"),
        }
    }
}

#[test]
fn malformed_xml_stays_invalid_at_an_exact_budget() {
    for xml in [
        b"<".as_slice(),
        b"<a",
        b"<a b=\"x",
        b"<a b=\"x\"",
        b"<a>x</b>",
        b"<a>&amp",
        b"<!--x",
        b"<![CDATA[x",
        b"<?p x",
        b"<a></a",
    ] {
        for limit in [xml.len() as u64, u64::MAX] {
            let (_, error) = rejected(xml, limit);
            assert!(!error.contains("limit exceeded"), "{error}");
        }
    }
}

#[test]
fn reads_after_eof_and_after_errors_do_not_resume() {
    let mut reader = XmlReader::new(Cursor::new(b"<a/>".to_vec()), 4);
    let mut buf = Vec::new();
    assert!(matches!(
        reader.read_event_into(&mut buf),
        Ok(Event::Empty(_))
    ));
    for _ in 0..3 {
        assert!(matches!(reader.read_event_into(&mut buf), Ok(Event::Eof)));
    }

    for (xml, limit) in [
        (b"<a/><b/>".to_vec(), 4),
        (
            [b"<a b=\"".as_slice(), &vec![b'x'; MAX], b"\"/><b/>"].concat(),
            u64::MAX,
        ),
    ] {
        let mut reader = XmlReader::new(Cursor::new(xml), limit);
        let mut buf = Vec::new();
        let error = loop {
            buf.clear();
            match reader.read_event_into(&mut buf) {
                Ok(Event::Eof) => panic!("accepted"),
                Ok(_) => (),
                Err(error) => break error,
            }
        };
        for _ in 0..2 {
            buf.clear();
            assert_eq!(reader.read_event_into(&mut buf).unwrap_err(), error);
        }
    }
}

#[test]
fn budget_errors_report_the_exceeded_limit_without_a_stale_position() {
    let (_, error) = rejected(b"<a/><b/>", 4);
    assert!(error.contains("scan byte limit of 4 bytes"), "{error}");
    assert!(!error.contains("byte 0"), "{error}");

    let xml = [b"<a/><b c=\"".as_slice(), &vec![b'x'; MAX], b"\"/>"].concat();
    let (_, error) = rejected(&xml, u64::MAX);
    assert!(error.contains("token starting at input byte 4"), "{error}");
    assert!(error.contains(&format!("exceeds {MAX} bytes")), "{error}");
}

fn budget_reader(xml: &[u8], limit: u64) -> BudgetReader<Cursor<Vec<u8>>> {
    BudgetReader {
        input: BufReader::new(Cursor::new(xml.to_vec())),
        consumed: 0,
        total_limit: limit,
        token_used: 0,
        token_start: 0,
    }
}

#[test]
fn budget_reader_read_respects_eof_and_limits() {
    let mut reader = budget_reader(b"abcd", 4);
    assert_eq!(reader.read(&mut []).unwrap(), 0);
    let mut out = [0; 8];
    assert_eq!(reader.read(&mut out).unwrap(), 4);
    assert_eq!(&out[..4], b"abcd");
    assert_eq!(reader.read(&mut out).unwrap(), 0);
    assert_eq!(reader.read(&mut out).unwrap(), 0);

    let mut reader = budget_reader(b"abcde", 4);
    assert_eq!(reader.read(&mut out).unwrap(), 4);
    assert!(reader.read(&mut out).is_err());
}
