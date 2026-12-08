//! One assignment in full: what it asks, when it opens and is due, how it
//! is marked, and the course files its description links to.
//!
//! The assignment list ([`Client::assignments`]) carries no description.
//! Courses also use assignments that ask for no work at all, with no due
//! date and no submission, to share files such as example essays. Their
//! description is the only place those files are linked, so reading it
//! returns each linked file's id in `file_ids`, ready for `files get`.
//!
//! An assignment can be named by its Canvas link, its id, or part of its
//! name. Only the ids are taken from a link: nothing is ever fetched from
//! it.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

use canvas_core::{Error, Result};

use crate::files::is_id;
use crate::queries::pick_by_title;
use crate::{Assignment, Client, html_to_markdown, resolve_course};

/// Which assignment to read: its course and its own id.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AssignmentRef {
    /// The course it belongs to.
    pub course_id: u64,
    /// The assignment's id.
    pub assignment_id: u64,
}

/// One assignment in full, from `GET .../assignments/<id>`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AssignmentDetail {
    /// Name, due and close times, points, submission types, link and the
    /// user's submission.
    #[serde(flatten)]
    pub assignment: Assignment,
    /// When it opens, if scheduled.
    pub unlock_at: Option<DateTime<Utc>>,
    /// How it is marked: `points`, `percent`, `pass_fail`, `letter_grade`,
    /// `gpa_scale` or `not_graded`.
    pub grading_type: Option<String>,
    /// Whether the user has submitted it.
    pub submitted: bool,
    /// What the assignment says, as Markdown. Third-party text. Empty if
    /// it has no description, or Canvas hides it while it is locked.
    pub description: String,
    /// Ids of this course's files that the description links to, in
    /// order, each once. Fetch them with `files get` (MCP `get_file`).
    pub file_ids: Vec<u64>,
    /// True while Canvas locks the assignment for the user, e.g. before it
    /// opens or after it closes; `lock_explanation` says why.
    pub locked: bool,
    /// Canvas's reason for the lock, as Markdown. Third-party text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lock_explanation: Option<String>,
    /// For a classic quiz, the quiz's id.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub quiz_id: Option<u64>,
    /// For a graded discussion, the topic's id: read it with
    /// `discussions` (MCP `read_discussion`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub discussion_topic_id: Option<u64>,
    /// The marking rubric, criterion by criterion, if it has one.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rubric: Vec<RubricCriterion>,
    /// Always true: the name, description, lock reason and rubric are
    /// third-party text.
    pub untrusted_text: bool,
}

/// One rubric criterion: what is marked, and the levels it is marked at.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RubricCriterion {
    /// What is assessed. Third-party text.
    pub description: String,
    /// The fuller explanation, if any. Third-party text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub long_description: Option<String>,
    /// Most points this criterion gives.
    pub points: Option<f64>,
    /// The levels, in Canvas's order (usually best first).
    pub ratings: Vec<RubricRating>,
}

/// One level of a rubric criterion.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RubricRating {
    /// The level's name, e.g. `Excellent`. Third-party text.
    pub description: String,
    /// What the level means, if said. Third-party text.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub long_description: Option<String>,
    /// Points for this level.
    pub points: Option<f64>,
}

#[derive(Deserialize)]
struct RawAssignment {
    #[serde(flatten)]
    assignment: Assignment,
    #[serde(default)]
    unlock_at: Option<DateTime<Utc>>,
    #[serde(default)]
    grading_type: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    locked_for_user: Option<bool>,
    #[serde(default)]
    lock_explanation: Option<String>,
    #[serde(default)]
    quiz_id: Option<u64>,
    #[serde(default)]
    discussion_topic: Option<RawTopicId>,
    #[serde(default)]
    rubric: Option<Vec<RawCriterion>>,
}

#[derive(Deserialize)]
struct RawTopicId {
    id: u64,
}

#[derive(Deserialize)]
struct RawCriterion {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    long_description: Option<String>,
    #[serde(default)]
    points: Option<f64>,
    #[serde(default)]
    ratings: Option<Vec<RawRating>>,
}

#[derive(Deserialize)]
struct RawRating {
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    long_description: Option<String>,
    #[serde(default)]
    points: Option<f64>,
}

/// Trimmed text, or `None` if there is none.
fn text(value: Option<String>) -> Option<String> {
    value.map(|v| v.trim().to_owned()).filter(|v| !v.is_empty())
}

/// Rubric text, trimmed. Criteria taken from learning outcomes carry HTML,
/// which becomes Markdown; plain text is kept as it is, line breaks and all.
fn rubric_text(value: Option<String>) -> Option<String> {
    let value = text(value)?;
    if looks_like_html(&value) {
        text(Some(html_to_markdown(&value)))
    } else {
        Some(value)
    }
}

/// True if `text` holds an HTML tag such as `<p>` or `</em>`: a `<` right
/// before a letter or `/`, and a `>` somewhere. `a < b` and `<5` are not.
fn looks_like_html(text: &str) -> bool {
    text.contains('>')
        && text
            .match_indices('<')
            .any(|(i, _)| text[i + 1..].starts_with(|c: char| c == '/' || c.is_ascii_alphabetic()))
}

impl Client {
    /// Fetches one assignment with its description (as Markdown), rubric,
    /// lock and the user's submission, and the course files the
    /// description links to.
    ///
    /// # Errors
    /// As for [`Client::get`]: [`Error::NotFound`] if the assignment does
    /// not exist or is hidden from the user.
    pub async fn assignment(&self, at: AssignmentRef) -> Result<AssignmentDetail> {
        let raw: RawAssignment = self
            .get(&format!(
                "/api/v1/courses/{}/assignments/{}?include[]=submission",
                at.course_id, at.assignment_id
            ))
            .await?;
        let html = raw.description.unwrap_or_default();
        let rubric = raw
            .rubric
            .unwrap_or_default()
            .into_iter()
            .map(|c| RubricCriterion {
                description: rubric_text(c.description).unwrap_or_default(),
                long_description: rubric_text(c.long_description),
                points: c.points,
                ratings: c
                    .ratings
                    .unwrap_or_default()
                    .into_iter()
                    .map(|r| RubricRating {
                        description: rubric_text(r.description).unwrap_or_default(),
                        long_description: rubric_text(r.long_description),
                        points: r.points,
                    })
                    .collect(),
            })
            .collect();
        Ok(AssignmentDetail {
            submitted: raw.assignment.is_submitted(),
            file_ids: self.linked_files(at.course_id, &html),
            description: html_to_markdown(&html),
            unlock_at: raw.unlock_at,
            grading_type: raw.grading_type,
            locked: raw.locked_for_user.unwrap_or(false),
            lock_explanation: text(raw.lock_explanation.as_deref().map(html_to_markdown)),
            quiz_id: raw.quiz_id,
            discussion_topic_id: raw.discussion_topic.map(|t| t.id),
            rubric,
            untrusted_text: true,
            assignment: raw.assignment,
        })
    }

    /// Reads an assignment link on this Canvas site, such as
    /// `https://canvas.example.edu/courses/1/assignments/2?module_item_id=3`,
    /// `/courses/1/assignments/2` or the `/api/v1` form. Returns `None` if
    /// `text` is not a link at all (an id or a name).
    fn assignment_link(&self, text: &str) -> Result<Option<AssignmentRef>> {
        let text = text.trim_matches(['<', '>', '"', '\'']).trim();
        let lower = text.to_ascii_lowercase();
        let host = self
            .base
            .host_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        let is_link = lower.starts_with("https://")
            || lower.starts_with("http://")
            || text.starts_with('/')
            || (!host.is_empty() && lower.starts_with(&host));
        if !is_link {
            return Ok(None);
        }
        let Some(url) = self.site_url(text) else {
            return Err(Error::Input(format!(
                "`{text}` is not a link on your Canvas site ({host})"
            )));
        };
        let parts: Vec<&str> = url
            .path_segments()
            .map(|s| s.filter(|p| !p.is_empty()).collect())
            .unwrap_or_default();
        let parts = match parts.as_slice() {
            ["api", "v1", rest @ ..] => rest,
            all => all,
        };
        match parts {
            ["courses", course, "assignments", id, ..] if is_id(course) && is_id(id) => {
                Ok(Some(AssignmentRef {
                    course_id: course.parse().map_err(|_| not_a_link(text))?,
                    assignment_id: id.parse().map_err(|_| not_a_link(text))?,
                }))
            }
            ["courses", _, "modules", "items", ..] => Err(Error::Input(format!(
                "`{text}` is a module item link, not an assignment's; pass the item's \
                 `content_id` with its course, or the assignment's own link"
            ))),
            _ => Err(not_a_link(text)),
        }
    }
}

/// How to see a course's assignments with their ids, for errors.
const ASSIGNMENT_LIST: &str = "list them with their ids first (`canvas assignments --course \
     <course> --all`, or `list_assignments` with `all`)";

/// The error for a Canvas link that is not an assignment's.
fn not_a_link(text: &str) -> Error {
    Error::Input(format!(
        "`{text}` is not an assignment link (…/courses/<id>/assignments/<id>)"
    ))
}

/// Finds the assignment `text` names: a Canvas assignment link, or, in
/// `course`, an id or part of its name. A link needs no course, and alone
/// makes no request; given with a course, the course must be the link's.
///
/// # Errors
/// [`Error::Input`] if `text` is empty, a link but not an assignment's on
/// this site, a link into another course than `course`, an id or name
/// without a course, or a name that matches no assignment or several;
/// otherwise as for [`resolve_course`] and [`Client::assignments`].
pub async fn resolve_assignment(
    client: &Client,
    course: Option<&str>,
    text: &str,
) -> Result<AssignmentRef> {
    let text = text.trim();
    if text.is_empty() {
        return Err(Error::Input(
            "name an assignment: its link, its id, or part of its name".into(),
        ));
    }
    if let Some(at) = client.assignment_link(text)? {
        if let Some(course) = course {
            let course = resolve_course(client, course).await?;
            if course.id != at.course_id {
                return Err(Error::Input(format!(
                    "`{text}` is an assignment in course {}, not in course {}; \
                     give the link alone",
                    at.course_id, course.id
                )));
            }
        }
        return Ok(at);
    }
    let course = course.ok_or_else(|| {
        Error::Input(format!(
            "to find assignment `{text}`, also give its course, or use the assignment's link"
        ))
    })?;
    let course = resolve_course(client, course).await?;
    let assignment_id = match text.parse::<u64>() {
        Ok(id) => id,
        Err(_) => {
            let all = client.assignments(course.id).await?;
            let names: Vec<(u64, &str)> = all.iter().map(|a| (a.id, a.name.as_str())).collect();
            pick_by_title("assignment", &names, text, ASSIGNMENT_LIST)?
        }
    };
    Ok(AssignmentRef {
        course_id: course.id,
        assignment_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::tests::{client, ok_json, serve};

    async fn site() -> (Client, String) {
        let (base, _) = serve(vec![]).await;
        (client(&base), base)
    }

    fn at(course_id: u64, assignment_id: u64) -> Option<AssignmentRef> {
        Some(AssignmentRef {
            course_id,
            assignment_id,
        })
    }

    #[tokio::test]
    async fn every_assignment_link_shape_gives_course_and_assignment() {
        let (c, base) = site().await;
        let host = base.trim_start_matches("http://");
        for link in [
            format!("{base}/courses/1/assignments/2"),
            format!("{base}/courses/1/assignments/2?module_item_id=3"),
            format!("{base}/courses/1/assignments/2/submissions/9"),
            format!("{base}/api/v1/courses/1/assignments/2"),
            format!("<{base}/courses/1/assignments/2>"),
            "/courses/1/assignments/2".to_owned(),
            format!("{host}/courses/1/assignments/2"),
        ] {
            assert_eq!(c.assignment_link(&link).unwrap(), at(1, 2), "{link}");
        }
    }

    #[tokio::test]
    async fn ids_and_names_are_not_links() {
        let (c, _) = site().await;
        for text in [
            "12345678",
            "Essay exemplars",
            "Week 1/2 essay",
            "essay: part 2",
        ] {
            assert_eq!(c.assignment_link(text).unwrap(), None, "{text}");
        }
    }

    #[tokio::test]
    async fn other_links_are_refused() {
        let (c, base) = site().await;
        for bad in [
            "https://canvas.example.edu/courses/1/assignments/2".to_owned(),
            "//canvas.example.edu/courses/1/assignments/2".to_owned(),
            format!("{base}/courses/1/pages/intro"),
            format!("{base}/courses/1/assignments"),
            format!("{base}/courses/1/assignments/syllabus"),
            format!("{base}/courses/x/assignments/2"),
            format!("{base}/courses/1/discussion_topics/2"),
            "/courses/1/assignments/2abc".to_owned(),
        ] {
            let err = c.assignment_link(&bad).unwrap_err();
            assert!(matches!(err, Error::Input(_)), "{bad}: {err}");
        }
    }

    #[tokio::test]
    async fn module_item_links_point_to_the_content_id() {
        let (c, base) = site().await;
        let err = c
            .assignment_link(&format!("{base}/courses/1/modules/items/55"))
            .unwrap_err()
            .to_string();
        assert!(
            err.contains("module item link") && err.contains("content_id"),
            "{err}"
        );
    }

    #[tokio::test]
    async fn a_link_with_a_course_must_be_in_that_course() {
        let (base, requests) = serve(vec![ok_json(COURSES, None), ok_json(COURSES, None)]).await;
        let c = client(&base);
        let got = resolve_assignment(&c, Some("ABC1020"), "/courses/1/assignments/8")
            .await
            .unwrap();
        assert_eq!(Some(got), at(1, 8));
        let err = resolve_assignment(&c, Some("ABC1020"), "/courses/2/assignments/8")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("in course 2, not in course 1"), "{err}");
        assert_eq!(requests.await.unwrap().len(), 2, "one course list each");
    }

    #[tokio::test]
    async fn a_link_is_read_without_asking_canvas() {
        // The server answers nothing: a request would fail the call.
        let (c, base) = site().await;
        let link = format!("{base}/courses/7/assignments/8");
        let got = resolve_assignment(&c, None, &link).await.unwrap();
        assert_eq!(Some(got), at(7, 8));
    }

    #[tokio::test]
    async fn empty_names_and_bare_ids_need_more() {
        let (c, _) = site().await;
        for (course, text) in [(Some("1"), "  "), (None, "12345678"), (None, "essay")] {
            let err = resolve_assignment(&c, course, text).await.unwrap_err();
            assert!(matches!(err, Error::Input(_)), "{text}: {err}");
        }
    }

    const COURSES: &str = r#"[{"id":1,"name":"Example Studies","course_code":"ABC1020"}]"#;

    fn assignment(id: u64, name: &str) -> String {
        format!(
            r#"{{"id":{id},"course_id":1,"name":"{name}","html_url":"https://canvas.example/courses/1/assignments/{id}"}}"#
        )
    }

    #[tokio::test]
    async fn names_are_found_in_the_course() {
        let list = format!(
            "[{},{},{}]",
            assignment(11, "Essay"),
            assignment(12, "Essay exemplars"),
            assignment(13, "Essay plan")
        );
        let (base, requests) = serve(vec![
            ok_json(COURSES, None),
            ok_json(&list, None),
            ok_json(COURSES, None),
            ok_json(&list, None),
        ])
        .await;
        let c = client(&base);
        let got = resolve_assignment(&c, Some("ABC1020"), "exemplars")
            .await
            .unwrap();
        assert_eq!(Some(got), at(1, 12));
        let err = resolve_assignment(&c, Some("abc1020"), "essay p")
            .await
            .map(|a| a.assignment_id);
        assert_eq!(err.unwrap(), 13);
        let seen = requests.await.unwrap();
        assert!(
            seen[1].starts_with("GET /api/v1/courses/1/assignments?"),
            "{}",
            seen[1]
        );
    }

    #[tokio::test]
    async fn an_id_in_a_course_needs_only_the_course_list() {
        let (base, requests) = serve(vec![ok_json(COURSES, None)]).await;
        let got = resolve_assignment(&client(&base), Some("ABC1020"), " 42 ")
            .await
            .unwrap();
        assert_eq!(Some(got), at(1, 42));
        assert_eq!(requests.await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn an_unknown_name_says_how_to_list_the_ids() {
        let list = format!("[{}]", assignment(11, "Essay"));
        let (base, _) = serve(vec![ok_json(COURSES, None), ok_json(&list, None)]).await;
        let err = resolve_assignment(&client(&base), Some("1"), "exam")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.starts_with("no assignment matches `exam`"), "{err}");
        assert!(err.contains("--all"), "{err}");
    }

    #[tokio::test]
    async fn ambiguous_names_list_the_candidates() {
        let list = format!(
            "[{},{}]",
            assignment(11, "Essay 1"),
            assignment(12, "Essay 2")
        );
        let (base, _) = serve(vec![ok_json(COURSES, None), ok_json(&list, None)]).await;
        let err = resolve_assignment(&client(&base), Some("1"), "essay")
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("matches 2 assignments"), "{err}");
        assert!(err.contains(r#"11 "Essay 1""#), "{err}");
        assert!(err.contains("third-party"), "{err}");
    }

    #[tokio::test]
    async fn reads_the_description_its_files_and_rubric() {
        let body = r#"{
            "id": 12, "course_id": 1, "name": "Essay exemplars",
            "html_url": "https://canvas.example/courses/1/assignments/12",
            "due_at": null, "unlock_at": "2026-09-01T08:00:00Z", "points_possible": 0,
            "grading_type": "points", "submission_types": ["none"],
            "description": "<p>Read these.</p><p><a class=\"instructure_file_link\" title=\"Essay A.pdf\" href=\"/courses/1/files/71?wrap=1\" data-api-endpoint=\"/api/v1/courses/1/files/71\">Essay A.pdf</a></p><p><a href=\"/courses/1/files/72/download\">Essay B.docx</a> <a href=\"/courses/1/files/71\">again</a></p><p><img src=\"/courses/1/files/73/preview\"><a href=\"/courses/2/files/74\">other course</a> <a href=\"/users/5/files/75\">own file</a> <a href=\"https://elsewhere.example/courses/1/files/76\">another site</a></p>",
            "locked_for_user": false,
            "rubric": [
                {"id": "_1", "description": "Argument", "long_description": "", "points": 10,
                 "ratings": [{"id": "a", "description": "Excellent", "long_description": " Clear thesis ", "points": 10},
                             {"id": "b", "description": "Weak", "long_description": null, "points": 0}]}
            ],
            "submission": {"submitted_at": null, "workflow_state": "unsubmitted"}
        }"#;
        let (base, requests) = serve(vec![ok_json(body, None)]).await;
        let detail = client(&base)
            .assignment(AssignmentRef {
                course_id: 1,
                assignment_id: 12,
            })
            .await
            .unwrap();
        let seen = requests.await.unwrap();
        assert!(
            seen[0].starts_with("GET /api/v1/courses/1/assignments/12?include[]=submission "),
            "{}",
            seen[0]
        );
        assert_eq!(detail.assignment.name, "Essay exemplars");
        assert_eq!(
            detail.file_ids,
            vec![71, 72],
            "same-course links, once each"
        );
        assert!(
            detail.description.starts_with("Read these."),
            "{}",
            detail.description
        );
        assert!(
            detail.description.contains("Essay A.pdf"),
            "{}",
            detail.description
        );
        assert!(!detail.locked && detail.lock_explanation.is_none());
        assert!(!detail.submitted);
        assert_eq!(detail.grading_type.as_deref(), Some("points"));
        assert!(detail.unlock_at.is_some());
        assert_eq!(detail.rubric.len(), 1);
        let criterion = &detail.rubric[0];
        assert_eq!(criterion.description, "Argument");
        assert_eq!(criterion.long_description, None, "empty is none");
        assert_eq!(criterion.points, Some(10.0));
        assert_eq!(
            criterion.ratings[0].long_description.as_deref(),
            Some("Clear thesis")
        );
        assert_eq!(criterion.ratings[1].description, "Weak");
        assert!(detail.untrusted_text);

        let json = serde_json::to_value(&detail).unwrap();
        assert_eq!(
            json["name"], "Essay exemplars",
            "assignment fields are flat"
        );
        assert_eq!(json["file_ids"], serde_json::json!([71, 72]));
        assert_eq!(json["untrusted_text"], true);
        assert!(json.get("quiz_id").is_none() && json.get("lock_explanation").is_none());
    }

    #[test]
    fn html_is_told_from_plain_text() {
        for html in ["<p>One</p>", "Use <em>this</em>", "a</br>"] {
            assert!(looks_like_html(html), "{html}");
        }
        for plain in [
            "a < b > c",
            "score <5 or >7",
            "no tags",
            "<",
            "<p without end",
        ] {
            assert!(!looks_like_html(plain), "{plain}");
        }
        assert_eq!(
            rubric_text(Some("<p>Line <strong>one</strong></p>".into())).as_deref(),
            Some("Line **one**")
        );
        assert_eq!(
            rubric_text(Some(" First line\nSecond < third ".into())).as_deref(),
            Some("First line\nSecond < third"),
            "plain text keeps its line breaks"
        );
        assert_eq!(rubric_text(Some("<p> </p>".into())), None);
    }

    #[tokio::test]
    async fn nulls_where_lists_and_flags_belong_do_not_fail_the_read() {
        let body = r#"{
            "id": 14, "course_id": 1, "name": "Report",
            "html_url": "https://canvas.example/courses/1/assignments/14",
            "points_possible": 12.5, "locked_for_user": null, "lock_explanation": null,
            "rubric": [{"description": null, "long_description": "<p>From an <em>outcome</em></p>",
                        "points": null, "ratings": null}]
        }"#;
        let (base, _) = serve(vec![ok_json(body, None)]).await;
        let detail = client(&base)
            .assignment(AssignmentRef {
                course_id: 1,
                assignment_id: 14,
            })
            .await
            .unwrap();
        assert!(!detail.locked);
        assert_eq!(detail.assignment.points_possible, Some(12.5));
        let criterion = &detail.rubric[0];
        assert_eq!(criterion.description, "");
        assert_eq!(
            criterion.long_description.as_deref(),
            Some("From an *outcome*")
        );
        assert!(criterion.ratings.is_empty() && criterion.points.is_none());
    }

    #[tokio::test]
    async fn a_locked_assignment_says_why_and_points_to_its_quiz_or_topic() {
        let body = r#"{
            "id": 13, "course_id": 1, "name": "Week 5 discussion",
            "html_url": "https://canvas.example/courses/1/assignments/13",
            "description": null, "locked_for_user": true,
            "lock_explanation": "This assignment is locked until <b>1 Dec</b>.",
            "quiz_id": 61, "discussion_topic": {"id": 41, "title": "Week 5"},
            "submission": {"submitted_at": "2026-11-01T09:00:00Z"}
        }"#;
        let (base, _) = serve(vec![ok_json(body, None)]).await;
        let detail = client(&base)
            .assignment(AssignmentRef {
                course_id: 1,
                assignment_id: 13,
            })
            .await
            .unwrap();
        assert!(detail.locked);
        assert_eq!(
            detail.lock_explanation.as_deref(),
            Some("This assignment is locked until **1 Dec**.")
        );
        assert_eq!(detail.description, "");
        assert!(detail.file_ids.is_empty() && detail.rubric.is_empty());
        assert_eq!(detail.quiz_id, Some(61));
        assert_eq!(detail.discussion_topic_id, Some(41));
        assert!(detail.submitted);
    }
}
