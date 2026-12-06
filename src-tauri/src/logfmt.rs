//! The game logs in log4j XML (one `<log4j:Event>` per record, messages in
//! CDATA). This turns that into one plain `[LEVEL] logger: message` entry per
//! event; anything that isn't XML passes through untouched.

#[derive(Default)]
pub struct Log4j {
    /// Inside an `<log4j:Event>`: header fields and the text collected so far.
    event: Option<Event>,
}

struct Event {
    level: String,
    logger: String,
    message: String,
    throwable: String,
    /// Which CDATA block the current lines belong to.
    in_block: Option<Block>,
}

#[derive(Clone, Copy, PartialEq)]
enum Block {
    Message,
    Throwable,
}

fn attr(tag: &str, name: &str) -> String {
    let key = format!(" {name}=\"");
    tag.find(&key)
        .and_then(|i| {
            let rest = &tag[i + key.len()..];
            rest.find('"').map(|j| rest[..j].to_owned())
        })
        .unwrap_or_default()
}

impl Log4j {
    /// Feed one line; returns a finished entry when there is one.
    pub fn push(&mut self, line: &str) -> Option<String> {
        let t = line.trim_start();
        let Some(ev) = self.event.as_mut() else {
            if t.starts_with("<log4j:Event ") {
                self.event = Some(Event {
                    level: attr(t, "level"),
                    logger: attr(t, "logger"),
                    message: String::new(),
                    throwable: String::new(),
                    in_block: None,
                });
                return None;
            }
            let wrapper = t.starts_with("<?xml") || t.contains("log4j:Events");
            return (!wrapper).then(|| line.to_owned());
        };

        if t.starts_with("</log4j:Event>") {
            let ev = self.event.take()?;
            let mut out = format!("[{}] {}: {}", ev.level, ev.logger, ev.message);
            if !ev.throwable.is_empty() {
                out.push('\n');
                out.push_str(&ev.throwable);
            }
            return Some(out);
        }

        // A line can open a block, close it, or both.
        let mut rest = line;
        if ev.in_block.is_none() {
            for (open, block) in [
                ("<log4j:Message><![CDATA[", Block::Message),
                ("<log4j:Throwable><![CDATA[", Block::Throwable),
            ] {
                if let Some(i) = rest.find(open) {
                    rest = &rest[i + open.len()..];
                    ev.in_block = Some(block);
                    break;
                }
            }
        }
        let block = ev.in_block?;
        let (text, closed) = match rest.find("]]>") {
            Some(i) => (&rest[..i], true),
            None => (rest, false),
        };
        let buf = match block {
            Block::Message => &mut ev.message,
            Block::Throwable => &mut ev.throwable,
        };
        if !buf.is_empty() {
            buf.push('\n');
        }
        buf.push_str(text);
        if closed {
            ev.in_block = None;
        }
        None
    }
}
