use std::collections::BTreeMap;
use std::fs::File;
use std::io::{BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::time::{Instant, SystemTime};

use chrono::{DateTime, Utc};

use crate::bookmark::Bookmark;
use crate::{Line, LogSource, ScanOptions, parser, read_line};

const READ_BYTES: usize = 256 * 1024;

#[derive(Debug, Default)]
pub(crate) struct ScanCache {
    pub files: BTreeMap<PathBuf, ParsedFile>,
    pub retained_events: usize,
}

impl ScanCache {
    pub fn remove(&mut self, path: &Path) -> Option<ParsedFile> {
        let entry = self.files.remove(path)?;
        self.retained_events = self.retained_events.saturating_sub(entry.events.len());
        Some(entry)
    }
}

#[derive(Debug)]
pub(crate) struct ParsedFile {
    pub length: u64,
    pub modified: Option<SystemTime>,
    pub source: LogSource,
    pub since: DateTime<Utc>,
    pub max_line_bytes: usize,
    pub events: Vec<parser::Event>,
    pub skipped_lines: usize,
    pub complete: bool,
    pub stable: bool,
    resume: Option<Resume>,
}

/// What a later read of the same log needs to go on after its last whole line.
#[derive(Debug)]
struct Resume {
    bookmark: Bookmark,
    state: State,
}

/// The reading of a log up to the end of a line.
#[derive(Clone, Debug)]
struct State {
    parser: parser::Parser,
    events: usize,
    skipped_lines: usize,
}

impl ParsedFile {
    pub fn matches(
        &self,
        length: u64,
        modified: Option<SystemTime>,
        source: LogSource,
        since: DateTime<Utc>,
        max_line_bytes: usize,
    ) -> bool {
        self.complete
            && self.stable
            && self.length == length
            && self.modified == modified
            && self.reads_alike(source, since, max_line_bytes)
    }

    fn reads_alike(&self, source: LogSource, since: DateTime<Utc>, max_line_bytes: usize) -> bool {
        self.source == source && self.since <= since && self.max_line_bytes == max_line_bytes
    }
}

/// Read the log at `path`, going on from `earlier` when the log only grew since. A log that is
/// written to while it is read keeps what was read, or a long one in use would start over at every
/// scan.
pub(crate) fn parse_file(
    path: &Path,
    source: LogSource,
    options: &ScanOptions,
    since: DateTime<Utc>,
    earlier: Option<ParsedFile>,
    remaining: &mut u64,
    deadline: Instant,
) -> std::io::Result<ParsedFile> {
    let file = File::open(path)?;
    let metadata = file.metadata()?;
    let length = metadata.len();
    let modified = metadata.modified().ok();
    let mut reader = BufReader::with_capacity(READ_BYTES, file);
    let resumed = earlier
        .filter(|earlier| earlier.reads_alike(source, since, options.max_line_bytes))
        .and_then(|earlier| Some((earlier.resume?, earlier.events, earlier.since)))
        .filter(|(resume, _, _)| resume.bookmark.holds(&mut reader, length));
    let (mut state, mut events, since, mut offset) = match resumed {
        Some((resume, mut events, since)) => {
            events.truncate(resume.state.events);
            (resume.state, events, since, resume.bookmark.offset)
        }
        None => (
            State {
                parser: parser::Parser::new(source, path),
                events: 0,
                skipped_lines: 0,
            },
            Vec::new(),
            since,
            0,
        ),
    };
    reader.seek(SeekFrom::Start(offset))?;
    let mut complete = false;
    let mut torn = None;
    while *remaining > 0 && Instant::now() < deadline && events.len() < options.max_events {
        let before = *remaining;
        let Some(line) = read_line(&mut reader, options.max_line_bytes, remaining)? else {
            complete = true;
            break;
        };
        if !line.whole {
            // The rest of this line may be written any moment: reading on would take it for a
            // line of its own.
            torn = Some(state.clone());
            parse_line(&line, source, since, &mut state, &mut events);
            complete = *remaining > 0;
            break;
        }
        offset += before - *remaining;
        parse_line(&line, source, since, &mut state, &mut events);
    }
    let after = reader.get_ref().metadata();
    let stable =
        after.is_ok_and(|after| after.len() == length && after.modified().ok() == modified);
    let skipped_lines = state.skipped_lines;
    let resume = Bookmark::at(&mut reader, offset, length)
        .ok()
        .map(|bookmark| Resume {
            bookmark,
            state: torn.unwrap_or(state),
        });
    Ok(ParsedFile {
        length,
        modified,
        source,
        since,
        max_line_bytes: options.max_line_bytes,
        events,
        skipped_lines,
        complete,
        stable,
        resume,
    })
}

fn parse_line(
    line: &Line,
    source: LogSource,
    since: DateTime<Utc>,
    state: &mut State,
    events: &mut Vec<parser::Event>,
) {
    if line.oversized {
        let could_contain_usage = match source {
            LogSource::Claude => is_assistant_header(&line.bytes),
            LogSource::Codex => !is_compaction_header(&line.bytes),
        };
        if could_contain_usage {
            state.skipped_lines += 1;
        }
        return;
    }
    let relevant = std::str::from_utf8(&line.bytes).is_ok_and(|s| match source {
        LogSource::Claude => s.contains("\"assistant\"") && s.contains("\"usage\""),
        LogSource::Codex => [
            "token_count",
            "turn_context",
            "session_meta",
            "thread_settings_applied",
            "task_started",
        ]
        .iter()
        .any(|marker| s.contains(marker)),
    });
    if !relevant {
        return;
    }
    match serde_json::from_slice(&line.bytes) {
        Ok(value) => {
            if let Some(event) = state.parser.parse(&value)
                && event.timestamp >= since
            {
                events.push(event);
                state.events = events.len();
            }
        }
        Err(_) => state.skipped_lines += 1,
    }
}

fn is_assistant_header(prefix: &[u8]) -> bool {
    static TYPE: std::sync::LazyLock<regex::bytes::Regex> = std::sync::LazyLock::new(|| {
        regex::bytes::Regex::new(r#""type"\s*:\s*"assistant""#).unwrap()
    });
    TYPE.find_iter(prefix).any(|field| {
        let mut header = prefix[..field.end()].to_vec();
        header.push(b'}');
        serde_json::from_slice::<serde_json::Value>(&header)
            .is_ok_and(|value| value["type"] == "assistant")
    })
}

fn is_compaction_header(prefix: &[u8]) -> bool {
    let Some(payload) = prefix
        .windows(b"\"payload\"".len())
        .position(|window| window == b"\"payload\"")
    else {
        return false;
    };
    let Ok(text) = std::str::from_utf8(&prefix[..payload]) else {
        return false;
    };
    let header = format!("{}}}", text.trim_end().trim_end_matches(',').trim_end());
    serde_json::from_str::<serde_json::Value>(&header)
        .is_ok_and(|value| value["type"] == "compacted")
}
