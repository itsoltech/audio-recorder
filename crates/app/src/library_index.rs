//! Build the visible list without reading files or rearranging the saved index.
use ar_graph::Session;
use ar_library::RecordingEntry;
use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap};
use time::{UtcOffset, macros::format_description};
use uuid::Uuid;

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Filter {
    #[default]
    All,
    Favorites,
    Markers,
    Missing,
}
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Group {
    #[default]
    None,
    Date,
    Session,
    App,
}
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum Sort {
    #[default]
    Newest,
    Oldest,
    Title,
    Duration,
    Size,
}
#[derive(Default)]
pub struct Query {
    pub filter: Filter,
    pub group: Group,
    pub sort: Sort,
}
pub enum Row {
    Heading(String, usize),
    Take(usize),
}

pub type FileSizes = HashMap<Uuid, Option<u64>>;

pub fn session_name<'a>(entry: &'a RecordingEntry, sessions: &'a [Session]) -> &'a str {
    if let Some(session) = sessions.iter().find(|s| s.id == entry.session_id) {
        &session.name
    } else if entry.metadata.session_name.is_empty() {
        "Unknown session"
    } else {
        &entry.metadata.session_name
    }
}

impl Query {
    pub fn rows(
        &self,
        entries: &[RecordingEntry],
        sessions: &[Session],
        sizes: &FileSizes,
        offset: UtcOffset,
        search: &str,
    ) -> Vec<Row> {
        let search = search.to_lowercase();
        let mut matches = Vec::new();
        for (i, e) in entries.iter().enumerate() {
            let m = &e.metadata;
            let include = match self.filter {
                Filter::All => true,
                Filter::Favorites => m.favorite,
                Filter::Markers => !m.markers.is_empty(),
                Filter::Missing => sizes.get(&e.id) == Some(&None),
            };
            if !include {
                continue;
            }
            if !search.trim().is_empty() {
                let fields = [
                    e.title(),
                    session_name(e, sessions).to_owned(),
                    m.session_name.clone(),
                    m.applications.join(" "),
                    m.tags.join(" "),
                    m.markers
                        .iter()
                        .map(|m| m.note.as_str())
                        .collect::<Vec<_>>()
                        .join(" "),
                    e.format.label(),
                    e.started_at.to_offset(offset).date().to_string(),
                ]
                .join(" ")
                .to_lowercase();
                if !search.split_whitespace().all(|word| fields.contains(word)) {
                    continue;
                }
            }
            matches.push(i);
        }
        let newest = |&i: &usize| Reverse(entries[i].started_at);
        match self.sort {
            Sort::Newest => matches.sort_by_key(newest),
            Sort::Oldest => matches.sort_by_key(|&i| entries[i].started_at),
            Sort::Title => matches.sort_by_cached_key(|&i| entries[i].title().to_lowercase()),
            Sort::Duration => matches.sort_by_key(|&i| Reverse(entries[i].duration_ms)),
            Sort::Size => matches.sort_by_key(|&i| Reverse(sizes.get(&entries[i].id).copied().flatten())),
        }
        if self.group == Group::None {
            return matches.into_iter().map(Row::Take).collect();
        }
        let mut groups = BTreeMap::new();
        for i in matches {
            let e = &entries[i];
            let title = match self.group {
                Group::Date => e
                    .started_at
                    .to_offset(offset)
                    .format(format_description!("[year]-[month]-[day]"))
                    .unwrap_or_default(),
                Group::Session => session_name(e, sessions).to_owned(),
                Group::App if e.metadata.applications.is_empty() => "Other sources".to_owned(),
                Group::App => e.metadata.applications.join(" + "),
                Group::None => unreachable!(),
            };
            let key = (title.to_lowercase(), (self.group == Group::Session).then_some(e.session_id));
            groups
                .entry(key)
                .or_insert_with(|| (title, Vec::new()))
                .1
                .push(i);
        }
        let mut rows = Vec::new();
        let mut groups = groups.into_values();
        while let Some((title, items)) = if self.group == Group::Date && self.sort != Sort::Oldest {
            groups.next_back()
        } else {
            groups.next()
        } {
            rows.push(Row::Heading(title, items.len()));
            rows.extend(items.into_iter().map(Row::Take));
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ar_library::{Marker, RecordingMetadata, RecordingStatus};
    fn take(title: &str, start: i64) -> RecordingEntry {
        RecordingEntry {
            id: Uuid::new_v4(),
            session_id: Uuid::new_v4(),
            path: format!("{title}.wav").into(),
            started_at: time::OffsetDateTime::from_unix_timestamp(start).expect("valid date"),
            duration_ms: Some(500),
            format: ar_graph::RecordFormat::Wav { bits: 16 },
            channels: ar_graph::RecordChannels::Mono,
            status: RecordingStatus::Complete,
            error: None,
            metadata: RecordingMetadata::default(),
        }
    }
    #[test]
    fn search_combines_tags_session_app_marker_and_format() {
        let mut entries = [take("Music", 14), take("Głos", 0)];
        let m = &mut entries[1].metadata;
        m.session_name = "Projekt".into();
        m.applications = vec!["FaceTime".into()];
        m.tags = vec!["Rozmowa".into()];
        m.favorite = true;
        m.markers.push(Marker {
            at_ms: 20,
            note: "Wstęp".into(),
        });
        for filter in [Filter::All, Filter::Markers, Filter::Favorites] {
            let q = Query {
                filter,
                ..Default::default()
            };
            assert!(matches!(
                q.rows(&entries, &[], &FileSizes::new(), UtcOffset::UTC, "GŁOS rozmowa PROJ time wstęp wav")
                    .as_slice(),
                [Row::Take(1)]
            ));
        }
    }
    #[test]
    fn sort_keeps_unknown_sizes_last_and_groups_independent_sessions() {
        let mut entries = [take("Beta", 1), take("Alpha", 3), take("Echo", 4)];
        entries[0].duration_ms = Some(1500);
        entries[1].duration_ms = Some(1000);
        let sizes = FileSizes::from([(entries[0].id, Some(40)), (entries[2].id, Some(400))]);
        let results = |sort| {
            Query {
                sort,
                ..Default::default()
            }
            .rows(&entries, &[], &sizes, UtcOffset::UTC, "")
            .into_iter()
            .filter_map(|row| match row {
                Row::Take(i) => Some(i),
                Row::Heading(..) => None,
            })
            .collect::<Vec<_>>()
        };
        assert_eq!(results(Sort::Newest), [2, 1, 0]);
        assert_eq!(results(Sort::Title), [1, 0, 2]);
        assert_eq!(results(Sort::Size), [2, 0, 1]);
        assert_eq!(results(Sort::Duration), [0, 1, 2]);
        for e in &mut entries {
            e.metadata.session_name = "Same name".into();
        }
        let rows = Query {
            group: Group::Session,
            ..Default::default()
        }
        .rows(&entries, &[], &sizes, UtcOffset::UTC, "");
        assert_eq!(rows.len(), 6);
    }

    #[test]
    fn grouping_uses_local_day_and_missing_is_distinct_from_loading() {
        let entries = [take("B", 0), take("A", 3601)];
        let mut q = Query {
            group: Group::Date,
            ..Default::default()
        };
        let sizes = FileSizes::from([(entries[0].id, None)]);
        let offset = UtcOffset::from_hms(-1, 0, 0).expect("offset");
        assert!(
            matches!(q.rows(&entries,&[],&sizes,offset,"").as_slice(),[Row::Heading(day,1),Row::Take(1),Row::Heading(_,1),Row::Take(0)] if day=="1970-01-01")
        );
        q.group = Group::None;
        q.filter = Filter::Missing;
        assert!(matches!(q.rows(&entries, &[], &sizes, offset, "").as_slice(), [Row::Take(0)]));
    }
}
