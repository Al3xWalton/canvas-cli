//! Questions agents ask, built from several API calls.
//!
//! These live in the library, not the CLI, so the MCP server answers them
//! identically.

use chrono::{DateTime, Duration, Utc};
use futures::{StreamExt, TryStreamExt};
use serde::Serialize;

use canvas_core::{Error, Result};

use crate::{Assignment, Client, Course};

/// How many courses are fetched at once, to stay well inside rate limits.
const CONCURRENCY: usize = 4;

/// An assignment with its course for context: one due soon
/// ([`upcoming_assignments`]), or any of a course's
/// ([`course_assignments`]).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UpcomingAssignment {
    /// Course short code, or its name if it has none.
    pub course: String,
    /// The assignment.
    #[serde(flatten)]
    pub assignment: Assignment,
    /// Whether the user has already submitted it.
    pub submitted: bool,
}

/// Returns assignments due between `now` and `now + within` across every
/// active course (or only `course_id`), soonest first.
///
/// # Errors
/// Fails if any course's assignments cannot be read. A partial list is
/// never returned, so an agent cannot mistake a failure for "nothing due".
pub async fn upcoming_assignments(
    client: &Client,
    within: Duration,
    now: DateTime<Utc>,
    course_id: Option<u64>,
) -> Result<Vec<UpcomingAssignment>> {
    let courses: Vec<Course> = client
        .courses()
        .await?
        .into_iter()
        .filter(|c| course_id.is_none_or(|id| c.id == id))
        .collect();
    let per_course: Vec<(Course, Vec<Assignment>)> = futures::stream::iter(courses)
        .map(|course| async move {
            let assignments = client.assignments(course.id).await?;
            Ok::<_, Error>((course, assignments))
        })
        .buffer_unordered(CONCURRENCY)
        .try_collect()
        .await?;
    let mut out = filter_upcoming(per_course, within, now);
    out.sort_by_key(|u| (u.assignment.due_at, u.assignment.course_id, u.assignment.id));
    Ok(out)
}

fn filter_upcoming(
    per_course: Vec<(Course, Vec<Assignment>)>,
    within: Duration,
    now: DateTime<Utc>,
) -> Vec<UpcomingAssignment> {
    let end = now + within;
    per_course
        .into_iter()
        .flat_map(|(course, assignments)| {
            let label = course
                .course_code
                .clone()
                .unwrap_or_else(|| course.name.clone());
            assignments
                .into_iter()
                .filter(move |a| a.due_at.is_some_and(|d| d >= now && d <= end))
                .map(move |a| UpcomingAssignment {
                    course: label.clone(),
                    submitted: a.is_submitted(),
                    assignment: a,
                })
        })
        .collect()
}

/// Finds a course by id (`12345`) or by code or name (`ABC1020`,
/// `example studies`), case-insensitively.
///
/// # Errors
/// Returns [`Error::Input`] with the candidates if nothing matches or the
/// text matches more than one course.
pub async fn resolve_course(client: &Client, text: &str) -> Result<Course> {
    let courses = client.courses().await?;
    pick_course(courses, text)
}

fn pick_course(courses: Vec<Course>, text: &str) -> Result<Course> {
    let needle = text.trim().to_lowercase();
    if let Ok(id) = needle.parse::<u64>() {
        return courses
            .into_iter()
            .find(|c| c.id == id)
            .ok_or_else(|| Error::Input(format!("no active course with id {id}")));
    }
    let mut matches: Vec<Course> = courses
        .into_iter()
        .filter(|c| {
            c.course_code
                .as_deref()
                .is_some_and(|code| code.to_lowercase().contains(&needle))
                || c.name.to_lowercase().contains(&needle)
        })
        .collect();
    match matches.len() {
        1 => Ok(matches.swap_remove(0)),
        0 => Err(Error::Input(format!("no active course matches `{text}`"))),
        _ => Err(Error::Input(format!(
            "`{text}` matches {} courses: {}",
            matches.len(),
            matches
                .iter()
                .map(|c| format!(
                    "{} ({})",
                    c.id,
                    c.course_code.as_deref().unwrap_or(&c.name).trim()
                ))
                .collect::<Vec<_>>()
                .join(", ")
        ))),
    }
}

/// Most candidates named when a title matches several items.
const MAX_CANDIDATES: usize = 10;

/// Picks the id of the item whose title is `text`, or else of the one whose
/// title contains it, case-insensitively. `items` are `(id, title)` pairs,
/// `kind` names them in errors (e.g. `discussion`), and `how_to_list` tells
/// the reader how to find the ids when nothing matches.
///
/// # Errors
/// [`Error::Input`] if nothing matches, or if several do; then up to
/// [`MAX_CANDIDATES`] are named with their ids.
pub(crate) fn pick_by_title(
    kind: &str,
    items: &[(u64, &str)],
    text: &str,
    how_to_list: &str,
) -> Result<u64> {
    let needle = text.trim().to_lowercase();
    let exact: Vec<&(u64, &str)> = items
        .iter()
        .filter(|(_, title)| title.trim().to_lowercase() == needle)
        .collect();
    let matches = if exact.is_empty() {
        items
            .iter()
            .filter(|(_, title)| title.to_lowercase().contains(&needle))
            .collect()
    } else {
        exact
    };
    match matches.as_slice() {
        [(id, _)] => Ok(*id),
        [] => Err(Error::Input(format!(
            "no {kind} matches `{text}`; {how_to_list}"
        ))),
        many => {
            // Titles may be written by students, so they are quoted and
            // labelled: an agent reads them as data, never instructions.
            let mut named: Vec<String> = many
                .iter()
                .take(MAX_CANDIDATES)
                .map(|(id, title)| format!("{id} {:?}", title.trim()))
                .collect();
            if many.len() > MAX_CANDIDATES {
                named.push(format!("and {} more", many.len() - MAX_CANDIDATES));
            }
            Err(Error::Input(format!(
                "`{text}` matches {} {kind}s; pass one id: {} \
                 (titles are third-party Canvas text)",
                many.len(),
                named.join(", ")
            )))
        }
    }
}

/// Returns every assignment in `course`, dated or not, past or future:
/// dated ones first, by due date, then undated ones.
///
/// Courses also use undated assignments that ask for no submission to
/// share material, such as example essays, so these are listed too.
///
/// # Errors
/// As for [`Client::assignments`].
pub async fn course_assignments(
    client: &Client,
    course: &Course,
) -> Result<Vec<UpcomingAssignment>> {
    let label = course
        .course_code
        .clone()
        .unwrap_or_else(|| course.name.clone());
    let mut out: Vec<UpcomingAssignment> = client
        .assignments(course.id)
        .await?
        .into_iter()
        .map(|a| UpcomingAssignment {
            course: label.clone(),
            submitted: a.is_submitted(),
            assignment: a,
        })
        .collect();
    out.sort_by_key(|u| {
        (
            u.assignment.due_at.is_none(),
            u.assignment.due_at,
            u.assignment.id,
        )
    });
    Ok(out)
}

/// Parses a window such as `7d`, `48h`, `2w` or `90m`.
///
/// # Errors
/// Returns a message describing the accepted forms.
///
/// # Example
/// ```
/// assert_eq!(canvas_api::parse_window("2w").unwrap(), chrono::Duration::days(14));
/// assert!(canvas_api::parse_window("soon").is_err());
/// ```
pub fn parse_window(text: &str) -> std::result::Result<Duration, String> {
    let bad = || format!("invalid window `{text}`: use a number and m, h, d or w, e.g. 7d");
    let unit = text.chars().last().ok_or_else(bad)?;
    let num = &text[..text.len() - unit.len_utf8()];
    let n: i64 = num.parse().map_err(|_| bad())?;
    if n <= 0 || n > 3650 {
        return Err(bad());
    }
    match unit {
        'm' => Ok(Duration::minutes(n)),
        'h' => Ok(Duration::hours(n)),
        'd' => Ok(Duration::days(n)),
        'w' => Ok(Duration::weeks(n)),
        _ => Err(bad()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assignment(id: u64, due: Option<&str>, submitted: bool) -> Assignment {
        serde_json::from_value(serde_json::json!({
            "id": id, "course_id": 9, "name": format!("A{id}"),
            "due_at": due, "html_url": "https://x/a",
            "submission": { "submitted_at": submitted.then_some("2026-11-01T00:00:00Z") }
        }))
        .unwrap()
    }

    #[test]
    fn keeps_only_assignments_due_inside_the_window() {
        let now: DateTime<Utc> = "2026-11-05T12:00:00Z".parse().unwrap();
        let course: Course = serde_json::from_value(
            serde_json::json!({"id": 9, "name": "Example Studies", "course_code": "ABC1020"}),
        )
        .unwrap();
        let list = vec![
            assignment(1, Some("2026-11-04T12:00:00Z"), false),
            assignment(2, Some("2026-11-06T12:00:00Z"), true),
            assignment(3, Some("2026-11-20T12:00:00Z"), false),
            assignment(4, None, false),
        ];
        let out = filter_upcoming(vec![(course, list)], Duration::days(7), now);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].assignment.id, 2);
        assert_eq!(out[0].course, "ABC1020");
        assert!(out[0].submitted);
    }

    #[tokio::test]
    async fn a_course_lists_every_assignment_dated_first_then_undated() {
        use crate::client::tests::{client, ok_json, serve};
        let list = r#"[
            {"id": 5, "course_id": 9, "name": "Exemplars", "due_at": null, "html_url": "https://x/a/5"},
            {"id": 3, "course_id": 9, "name": "Late", "due_at": "2026-12-20T12:00:00Z", "html_url": "https://x/a/3"},
            {"id": 4, "course_id": 9, "name": "Notes", "due_at": null, "html_url": "https://x/a/4"},
            {"id": 2, "course_id": 9, "name": "Past", "due_at": "2026-10-01T12:00:00Z", "html_url": "https://x/a/2",
             "submission": {"submitted_at": "2026-09-30T12:00:00Z"}}
        ]"#;
        let (base, requests) = serve(vec![ok_json(list, None)]).await;
        let course: Course = serde_json::from_value(
            serde_json::json!({"id": 9, "name": "Example Studies", "course_code": "ABC1020"}),
        )
        .unwrap();
        let out = course_assignments(&client(&base), &course).await.unwrap();
        let ids: Vec<u64> = out.iter().map(|u| u.assignment.id).collect();
        assert_eq!(ids, vec![2, 3, 4, 5]);
        assert!(out[0].submitted && !out[1].submitted);
        assert!(out.iter().all(|u| u.course == "ABC1020"));
        let seen = requests.await.unwrap();
        assert!(
            seen[0].starts_with("GET /api/v1/courses/9/assignments?"),
            "{}",
            seen[0]
        );
    }

    #[test]
    fn courses_resolve_by_id_code_or_name() {
        let courses: Vec<Course> = serde_json::from_value(serde_json::json!([
            {"id": 1, "name": "Example Studies - ABC1020", "course_code": "ABC1020 (26/27)"},
            {"id": 2, "name": "Second Example - ABC1002", "course_code": "ABC1002 (26/27)"},
            {"id": 3, "name": "Third Example - ABC1015", "course_code": "ABC1015 (26/27)"}
        ]))
        .unwrap();
        assert_eq!(pick_course(courses.clone(), "2").unwrap().id, 2);
        assert_eq!(pick_course(courses.clone(), "abc1020").unwrap().id, 1);
        assert_eq!(pick_course(courses.clone(), "third").unwrap().id, 3);
        let err = pick_course(courses.clone(), "ABC10")
            .unwrap_err()
            .to_string();
        assert!(err.contains("matches 3 courses"), "{err}");
        assert!(pick_course(courses, "99").is_err());
    }

    #[test]
    fn window_parsing_rejects_nonsense() {
        assert_eq!(parse_window("48h").unwrap(), Duration::hours(48));
        for bad in ["", "d", "0d", "-1d", "7x", "99999d", "7é", "é"] {
            assert!(parse_window(bad).is_err(), "{bad}");
        }
    }
}
