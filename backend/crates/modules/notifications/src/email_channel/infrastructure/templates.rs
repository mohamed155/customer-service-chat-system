//! Pure rendering for notification email messages.

use unicode_segmentation::UnicodeSegmentation;
use uuid::Uuid;

use crate::email_channel::domain::kind::EmailKind;

const TITLE_MAX_CHARS: usize = 120;
const BODY_MAX_CHARS: usize = 500;
const SUBJECT_MAX_CHARS: usize = 150;

/// Untrusted notification content to render for one recipient.
pub struct NotificationContent<'a> {
    /// The notification category.
    pub kind: EmailKind,
    /// The notification title, which may include customer supplied text.
    pub title: &'a str,
    /// The notification body, which may include customer supplied text.
    pub body: &'a str,
    /// The conversation opened by the email.
    pub subject_id: Uuid,
}

/// Dashboard links needed to render an email.
pub struct Links<'a> {
    /// The configured dashboard origin or base path.
    pub dashboard_base: &'a str,
    /// The signed unsubscribe token.
    pub unsubscribe_token: &'a str,
}

/// Rendered email fields ready for the email port.
pub struct Rendered {
    /// The email subject line.
    pub subject: String,
    /// The plain text alternative.
    pub text: String,
    /// The HTML alternative.
    pub html: String,
    /// Required one-click unsubscribe headers.
    pub headers: Vec<(String, String)>,
}

/// One notification included in a digest. The title is untrusted notification content.
pub struct DigestItem<'a> {
    /// The notification category.
    pub kind: EmailKind,
    /// The notification title, which may include customer supplied text.
    pub title: &'a str,
    /// The conversation opened by the email.
    pub subject_id: Uuid,
}

/// Dashboard links and one signed unsubscribe token per digest kind.
pub struct DigestLinks<'a> {
    /// The configured dashboard origin or base path.
    pub dashboard_base: &'a str,
    /// Signed unsubscribe tokens for the kinds in this digest. The first token signs the headers.
    /// Callers should provide at least one token; an empty list produces no unsubscribe headers.
    pub tokens: &'a [(EmailKind, String)],
}

/// English copy for one notification kind.
pub struct Catalog {
    /// Kind-specific subject prefix.
    pub label: &'static str,
    /// Main email heading.
    pub heading: &'static str,
    /// Supporting introductory sentence.
    pub intro: &'static str,
    /// Text shown on the conversation link.
    pub open_button: &'static str,
    /// Supporting unsubscribe copy.
    pub unsubscribe_text: &'static str,
}

/// Returns the English copy for a kind, falling back to English for other languages.
pub fn catalog(kind: EmailKind, _language: &str) -> &'static Catalog {
    static ESCALATION: Catalog = Catalog {
        label: "New escalation",
        heading: "A conversation needs a person",
        intro: "A customer conversation needs attention from your team.",
        open_button: "Open conversation",
        unsubscribe_text: "You can unsubscribe from notification emails at any time.",
    };
    static ASSIGNED: Catalog = Catalog {
        label: "Conversation assigned",
        heading: "A conversation was assigned to you",
        intro: "A customer conversation is now assigned to you.",
        open_button: "Open conversation",
        unsubscribe_text: "You can unsubscribe from notification emails at any time.",
    };
    static AI_FAILED: Catalog = Catalog {
        label: "AI response failed",
        heading: "The AI could not answer a customer",
        intro: "A customer conversation needs attention from your team.",
        open_button: "Open conversation",
        unsubscribe_text: "You can unsubscribe from notification emails at any time.",
    };
    static TOOL_APPROVAL: Catalog = Catalog {
        label: "Tool approval required",
        heading: "An action is waiting for your approval",
        intro: "An action in a customer conversation is waiting for review.",
        open_button: "Open conversation",
        unsubscribe_text: "You can unsubscribe from notification emails at any time.",
    };

    match kind {
        EmailKind::EscalationNew => &ESCALATION,
        EmailKind::ConversationAssigned => &ASSIGNED,
        EmailKind::AiResponseFailed => &AI_FAILED,
        EmailKind::ToolApprovalRequired => &TOOL_APPROVAL,
    }
}

/// Removes unsafe formatting controls, normalizes whitespace, and limits grapheme clusters.
fn clean_untrusted(value: &str, max_chars: usize) -> String {
    let mut normalized = String::with_capacity(value.len());
    for character in value.chars() {
        if is_bidi_or_zero_width_control(character) {
            continue;
        }
        if matches!(character, '\n' | '\r' | '\t') {
            normalized.push(' ');
        } else if !character.is_control() {
            normalized.push(character);
        }
    }

    let collapsed = normalized.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut graphemes = collapsed.graphemes(true);
    let prefix = graphemes.by_ref().take(max_chars).collect::<String>();
    if graphemes.next().is_some() {
        format!("{prefix}…")
    } else {
        prefix
    }
}

fn is_bidi_or_zero_width_control(character: char) -> bool {
    matches!(
        character,
        '\u{202A}'..='\u{202E}'
            | '\u{2066}'..='\u{2069}'
            | '\u{200E}'
            | '\u{200F}'
            | '\u{061C}'
            | '\u{200B}'..='\u{200D}'
            | '\u{2060}'
            | '\u{FEFF}'
    )
}

/// Escapes HTML text and attribute values.
fn escape_html(value: &str) -> String {
    let mut escaped = String::with_capacity(value.len());
    for character in value.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            '\'' => escaped.push_str("&#39;"),
            _ => escaped.push(character),
        }
    }
    escaped
}

fn normalized_base(base: &str) -> String {
    let Ok(mut parsed) = url::Url::parse(base) else {
        return base.trim_end_matches('/').to_owned();
    };
    parsed.set_query(None);
    parsed.set_fragment(None);
    let path = parsed.path().trim_end_matches('/').to_owned();
    parsed.set_path(&path);
    parsed.to_string().trim_end_matches('/').to_owned()
}

/// Builds the conversation page URL for a notification.
pub fn open_link(base: &str, subject_id: Uuid) -> String {
    format!(
        "{}/tenant/conversations/{subject_id}",
        normalized_base(base)
    )
}

fn percent_encode_token(token: &str) -> String {
    let mut encoded = String::with_capacity(token.len());
    for byte in token.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            // Writing to a String is infallible.
            let _ = write!(encoded, "%{byte:02X}");
        }
    }
    encoded
}

/// Builds the visible dashboard unsubscribe page URL.
pub fn unsubscribe_page_link(base: &str, token: &str) -> String {
    format!(
        "{}/unsubscribe?token={}",
        normalized_base(base),
        percent_encode_token(token)
    )
}

/// Builds the one-click unsubscribe endpoint URL used by the email header.
pub fn one_click_url(base: &str, token: &str) -> String {
    format!(
        "{}/api/v1/notification-emails/unsubscribe?token={}",
        normalized_base(base),
        percent_encode_token(token)
    )
}

/// Renders a notification email with safe text and HTML bodies and unsubscribe headers.
pub fn render_notification(content: &NotificationContent<'_>, links: &Links<'_>) -> Rendered {
    let copy = catalog(content.kind, "en");
    let title = clean_untrusted(content.title, TITLE_MAX_CHARS);
    let body = clean_untrusted(content.body, BODY_MAX_CHARS);
    let subject = clean_untrusted(
        &format!("{}: {title}", copy.label),
        SUBJECT_MAX_CHARS.saturating_sub(1),
    );
    let open_url = open_link(links.dashboard_base, content.subject_id);
    let unsubscribe_url = unsubscribe_page_link(links.dashboard_base, links.unsubscribe_token);
    let one_click = one_click_url(links.dashboard_base, links.unsubscribe_token);

    let text = format!(
        "{}\n\n{}\n\n{}\n\n{}\n\n{}: {}\n{}: {}",
        copy.heading,
        copy.intro,
        title,
        body,
        copy.open_button,
        open_url,
        copy.unsubscribe_text,
        unsubscribe_url
    );

    let safe_open_url = escape_html(&open_url);
    let safe_unsubscribe_url = escape_html(&unsubscribe_url);
    let safe_title = escape_html(&title);
    let safe_body = escape_html(&body);
    let html = format!(
        "<div style=\"font-family:Arial,sans-serif;color:#202124;line-height:1.5;max-width:640px;margin:0 auto;padding:24px\"><h1 style=\"font-size:22px;margin:0 0 12px\">{}</h1><p style=\"margin:0 0 20px\">{}</p><p style=\"margin:0 0 12px\"><bdi dir=\"auto\">{safe_title}</bdi></p><p style=\"margin:0 0 24px;white-space:pre-wrap\"><bdi dir=\"auto\">{safe_body}</bdi></p><p style=\"margin:0 0 24px\"><a href=\"{safe_open_url}\" style=\"display:inline-block;background:#2457c5;color:#fff;padding:10px 16px;text-decoration:none;border-radius:4px\">{}</a></p><p style=\"font-size:12px;color:#5f6368\">{} <a href=\"{safe_unsubscribe_url}\" style=\"color:#5f6368\">Unsubscribe</a></p></div>",
        escape_html(copy.heading),
        escape_html(copy.intro),
        escape_html(copy.open_button),
        escape_html(copy.unsubscribe_text),
    );

    Rendered {
        subject,
        text,
        html,
        headers: vec![
            ("List-Unsubscribe".to_owned(), format!("<{one_click}>")),
            (
                "List-Unsubscribe-Post".to_owned(),
                "List-Unsubscribe=One-Click".to_owned(),
            ),
        ],
    }
}

/// Renders a grouped digest with at most fifty notification links.
///
/// `links.tokens` should contain a signed token for every kind present in `items`; this function
/// tolerates an empty token list and omits unsubscribe headers and links in that case.
pub fn render_digest(items: &[DigestItem<'_>], links: &DigestLinks<'_>) -> Rendered {
    const MAX_LISTED_ITEMS: usize = 50;

    let total = items.len();
    let listed = total.min(MAX_LISTED_ITEMS);
    let summary = if total == 1 {
        format!("Daily summary: {total} notification needs your attention")
    } else {
        format!("Daily summary: {total} notifications need your attention")
    };
    let mut text = format!("{summary}\n\n");
    let mut html = format!(
        "<div style=\"font-family:Arial,sans-serif;color:#202124;line-height:1.5;max-width:640px;margin:0 auto;padding:24px\"><h1 style=\"font-size:22px;margin:0 0 20px\">{}</h1>",
        escape_html(&summary)
    );

    if total == 0 {
        const EMPTY_STATE: &str = "You're all caught up.";
        text.push_str(EMPTY_STATE);
        html.push_str(&format!("<p>{}</p>", escape_html(EMPTY_STATE)));
    } else {
        let mut remaining = listed;
        for kind in EmailKind::ALL {
            let group = items.iter().filter(|item| item.kind == kind);
            let group_items = group.take(remaining).collect::<Vec<_>>();
            if group_items.is_empty() {
                continue;
            }
            remaining -= group_items.len();
            let label = catalog(kind, "en").label;
            text.push_str(label);
            text.push('\n');
            html.push_str(&format!(
                "<h2 style=\"font-size:18px;margin:20px 0 8px\">{}</h2><ul style=\"margin:0;padding-left:24px\">",
                escape_html(label)
            ));

            for item in group_items {
                let title = clean_untrusted(item.title, TITLE_MAX_CHARS);
                let open_url = open_link(links.dashboard_base, item.subject_id);
                text.push_str(&format!("- {title}: {open_url}\n"));
                html.push_str(&format!(
                    "<li><bdi dir=\"auto\">{}</bdi>: <a href=\"{}\" style=\"color:#2457c5\">Open conversation</a></li>",
                    escape_html(&title),
                    escape_html(&open_url)
                ));
            }
            html.push_str("</ul>");
            text.push('\n');
        }

        if total > listed {
            let more = total - listed;
            let notifications_url = format!(
                "{}/tenant/notifications",
                normalized_base(links.dashboard_base)
            );
            text.push_str(&format!("and {more} more: {notifications_url}\n\n"));
            html.push_str(&format!(
                "<p><a href=\"{}\" style=\"color:#2457c5\">and {more} more</a></p>",
                escape_html(&notifications_url)
            ));
        }
    }

    for kind in EmailKind::ALL {
        if !items.iter().any(|item| item.kind == kind) {
            continue;
        }
        if let Some((_, token)) = links
            .tokens
            .iter()
            .find(|(token_kind, _)| *token_kind == kind)
        {
            let label = format!("Stop {} emails", catalog(kind, "en").label);
            let unsubscribe_url = unsubscribe_page_link(links.dashboard_base, token);
            text.push_str(&format!("{label}: {unsubscribe_url}\n"));
            html.push_str(&format!(
                "<p style=\"font-size:12px;color:#5f6368\"><a href=\"{}\" style=\"color:#5f6368\">{}</a></p>",
                escape_html(&unsubscribe_url),
                escape_html(&label)
            ));
        }
    }
    html.push_str("</div>");

    let mut headers = Vec::new();
    if let Some((_, first_token)) = links.tokens.first() {
        let one_click = one_click_url(links.dashboard_base, first_token);
        headers.push(("List-Unsubscribe".to_owned(), format!("<{one_click}>")));
        headers.push((
            "List-Unsubscribe-Post".to_owned(),
            "List-Unsubscribe=One-Click".to_owned(),
        ));
    }

    Rendered {
        subject: summary,
        text,
        html,
        headers,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn content<'a>(kind: EmailKind, title: &'a str, body: &'a str) -> NotificationContent<'a> {
        NotificationContent {
            kind,
            title,
            body,
            subject_id: Uuid::from_u128(0x1234),
        }
    }

    fn links<'a>(base: &'a str, token: &'a str) -> Links<'a> {
        Links {
            dashboard_base: base,
            unsubscribe_token: token,
        }
    }

    fn digest_item(kind: EmailKind, title: &str, id: u128) -> DigestItem<'_> {
        DigestItem {
            kind,
            title,
            subject_id: Uuid::from_u128(id),
        }
    }

    #[test]
    fn every_kind_renders_bodies_links_and_exact_headers() {
        for kind in EmailKind::ALL {
            let rendered = render_notification(
                &content(kind, "A title", "A body"),
                &links("https://dashboard.example/", "signed-token"),
            );
            let open = open_link("https://dashboard.example/", Uuid::from_u128(0x1234));
            let unsubscribe = unsubscribe_page_link("https://dashboard.example/", "signed-token");
            let one_click = one_click_url("https://dashboard.example/", "signed-token");
            assert!(!rendered.subject.is_empty());
            assert!(!rendered.text.is_empty());
            assert!(!rendered.html.is_empty());
            assert!(rendered.text.contains(&open));
            assert!(rendered.text.contains(&unsubscribe));
            assert!(rendered.html.contains(&open));
            assert!(rendered.html.contains(&unsubscribe));
            assert_eq!(
                rendered.headers,
                vec![
                    ("List-Unsubscribe".to_owned(), format!("<{one_click}>")),
                    (
                        "List-Unsubscribe-Post".to_owned(),
                        "List-Unsubscribe=One-Click".to_owned()
                    )
                ]
            );
        }
    }

    #[test]
    fn untrusted_html_is_escaped_and_subject_cannot_inject_headers() {
        let rendered = render_notification(
            &content(
                EmailKind::EscalationNew,
                "<script>alert(1)</script>\r\nBcc: x@y.com",
                "Body\r\nBcc: x@y.com",
            ),
            &links("https://dashboard.example", "token"),
        );
        assert!(rendered
            .html
            .contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!rendered.html.contains("<script>alert(1)</script>"));
        assert!(!rendered.subject.contains('\r'));
        assert!(!rendered.subject.contains('\n'));
    }

    #[test]
    fn long_body_is_grapheme_truncated_to_limit_and_ellipsis() {
        let body = "x".repeat(10_000);
        let rendered = render_notification(
            &content(EmailKind::ConversationAssigned, "title", &body),
            &links("https://dashboard.example", "token"),
        );
        let rendered_body = rendered
            .text
            .split("\n\n")
            .nth(3)
            .expect("text part contains the body paragraph");
        assert_eq!(rendered_body, format!("{}…", "x".repeat(BODY_MAX_CHARS)));
    }

    #[test]
    fn bidi_and_zero_width_controls_are_removed_while_arabic_and_hebrew_survive() {
        let input = "مرحبا\u{202E}עברית\u{200B} שלום";
        let cleaned = clean_untrusted(input, 100);
        assert_eq!(cleaned, "مرحباעברית שלום");
        assert_eq!(clean_untrusted("x\u{200D}y", 10), "xy");

        let rendered = render_notification(
            &content(EmailKind::EscalationNew, "مرحبا עברית", input),
            &links("https://dashboard.example", "token"),
        );
        assert!(rendered
            .html
            .contains("<bdi dir=\"auto\">مرحبا עברית</bdi>"));
        assert!(rendered
            .html
            .contains("<bdi dir=\"auto\">مرحباעברית שלום</bdi>"));
    }

    #[test]
    fn truncation_does_not_split_emoji_or_combining_sequences() {
        let input = format!("{}🙂e\u{301}z", "x".repeat(498));
        let cleaned = clean_untrusted(&input, 500);
        assert!(cleaned.ends_with("🙂e\u{301}…"));
    }

    #[test]
    fn untrusted_urls_are_text_only_and_dashboard_bases_normalize_slashes() {
        let body = "javascript:alert(1) https://evil.example";
        let rendered = render_notification(
            &content(EmailKind::AiResponseFailed, "title", body),
            &links("https://dashboard.example///", "token"),
        );
        assert!(rendered.text.contains(body));
        assert!(rendered.html.contains(body));
        assert!(!rendered.html.contains("href=\"javascript:"));
        assert!(!rendered.html.contains("href=\"https://evil.example"));
        assert_eq!(
            open_link("https://dashboard.example", Uuid::from_u128(0x1234)),
            open_link("https://dashboard.example///", Uuid::from_u128(0x1234))
        );
        assert_eq!(
            unsubscribe_page_link("https://dashboard.example", "token"),
            unsubscribe_page_link("https://dashboard.example/", "token")
        );
        assert_eq!(
            one_click_url("https://dashboard.example", "token"),
            one_click_url("https://dashboard.example/", "token")
        );
    }

    #[test]
    fn token_is_percent_encoded_and_html_attributes_are_escaped() {
        let token = "a&\"<>";
        let page = unsubscribe_page_link("https://dashboard.example", token);
        assert!(page.ends_with("token=a%26%22%3C%3E"));
        let rendered = render_notification(
            &content(EmailKind::ToolApprovalRequired, "title", "body"),
            &links("https://dashboard.example", token),
        );
        assert!(rendered.html.contains("token=a%26%22%3C%3E"));
        assert!(!rendered.html.contains("token=a&\"<>"));

        let escaped_base = render_notification(
            &content(EmailKind::ToolApprovalRequired, "title", "body"),
            &links("https://dashboard.example/?a=1&b=2", "token"),
        );
        assert!(escaped_base
            .html
            .contains("https://dashboard.example/tenant/conversations/"));
        assert!(!escaped_base.html.contains("a=1"));
    }

    #[test]
    fn renders_do_not_share_content_and_unknown_languages_fall_back_to_english() {
        let first = render_notification(
            &content(
                EmailKind::EscalationNew,
                "private first title",
                "private first body",
            ),
            &links("https://dashboard.example", "first-token"),
        );
        let second = render_notification(
            &content(EmailKind::EscalationNew, "second title", "second body"),
            &links("https://dashboard.example", "second-token"),
        );
        assert!(!second.text.contains("private first"));
        assert!(!second.html.contains("private first"));
        assert_eq!(
            catalog(EmailKind::EscalationNew, "ar").heading,
            catalog(EmailKind::EscalationNew, "en").heading
        );
        assert!(first.text.contains("private first body"));
    }

    #[test]
    fn digest_groups_in_kind_order_and_adds_one_unsubscribe_link_per_present_kind() {
        let items = [
            digest_item(EmailKind::ToolApprovalRequired, "tool item", 1),
            digest_item(EmailKind::EscalationNew, "first escalation", 2),
            digest_item(EmailKind::EscalationNew, "second escalation", 3),
        ];
        let tokens = [
            (EmailKind::ToolApprovalRequired, "token-tool".to_owned()),
            (EmailKind::EscalationNew, "token-escalation".to_owned()),
        ];
        let rendered = render_digest(
            &items,
            &DigestLinks {
                dashboard_base: "https://dashboard.example/",
                tokens: &tokens,
            },
        );

        assert_eq!(
            rendered.subject,
            "Daily summary: 3 notifications need your attention"
        );
        let escalation = rendered.text.find("New escalation").unwrap();
        let tool = rendered.text.find("Tool approval required").unwrap();
        assert!(escalation < tool);
        assert!(rendered.text.contains("first escalation"));
        assert!(rendered.text.contains("second escalation"));
        assert!(rendered.text.contains("tool item"));
        assert_eq!(
            rendered.text.matches("Stop New escalation emails:").count(),
            1
        );
        assert_eq!(
            rendered
                .text
                .matches("Stop Tool approval required emails:")
                .count(),
            1
        );
        assert!(!rendered.text.contains("Stop Conversation assigned emails:"));
        assert!(!rendered.text.contains("Stop AI response failed emails:"));
        assert_eq!(
            rendered
                .html
                .matches("Stop New escalation emails</a>")
                .count(),
            1
        );
        assert_eq!(
            rendered
                .html
                .matches("Stop Tool approval required emails</a>")
                .count(),
            1
        );
        assert!(!rendered.html.contains("Stop Conversation assigned emails"));
        assert!(!rendered.html.contains("Stop AI response failed emails"));
        assert_eq!(
            rendered.headers,
            vec![
                (
                    "List-Unsubscribe".to_owned(),
                    format!(
                        "<{}>",
                        one_click_url("https://dashboard.example/", "token-tool")
                    )
                ),
                (
                    "List-Unsubscribe-Post".to_owned(),
                    "List-Unsubscribe=One-Click".to_owned()
                )
            ]
        );
    }

    #[test]
    fn digest_lists_at_most_fifty_items_and_reports_the_true_total() {
        let titles = (0..53)
            .map(|index| format!("notification {index}"))
            .collect::<Vec<_>>();
        let items = titles
            .iter()
            .enumerate()
            .map(|(index, title)| digest_item(EmailKind::EscalationNew, title, index as u128))
            .collect::<Vec<_>>();
        let tokens = [(EmailKind::EscalationNew, "token".to_owned())];
        let rendered = render_digest(
            &items,
            &DigestLinks {
                dashboard_base: "https://dashboard.example",
                tokens: &tokens,
            },
        );

        assert_eq!(
            rendered.subject,
            "Daily summary: 53 notifications need your attention"
        );
        assert_eq!(rendered.text.matches("- notification ").count(), 50);
        assert_eq!(rendered.html.matches("<li>").count(), 50);
        assert!(rendered
            .text
            .contains("and 3 more: https://dashboard.example/tenant/notifications"));
        assert!(rendered.html.contains("and 3 more</a>"));
        assert!(rendered
            .html
            .contains("href=\"https://dashboard.example/tenant/notifications\""));
        assert!(!rendered.text.contains("notification 50:"));
    }

    #[test]
    fn digest_singular_subject_and_empty_state_are_well_formed() {
        let items = [digest_item(EmailKind::ConversationAssigned, "one item", 1)];
        let tokens = [(EmailKind::ConversationAssigned, "token".to_owned())];
        let rendered = render_digest(
            &items,
            &DigestLinks {
                dashboard_base: "https://dashboard.example",
                tokens: &tokens,
            },
        );
        assert_eq!(
            rendered.subject,
            "Daily summary: 1 notification needs your attention"
        );

        let empty = render_digest(
            &[],
            &DigestLinks {
                dashboard_base: "https://dashboard.example",
                tokens: &[],
            },
        );
        assert_eq!(
            empty.subject,
            "Daily summary: 0 notifications need your attention"
        );
        assert!(empty.text.contains("You're all caught up."));
        assert!(empty.html.contains("You&#39;re all caught up."));
        assert!(empty.headers.is_empty());
    }

    #[test]
    fn digest_cleans_and_escapes_hostile_titles_and_truncates_long_titles() {
        let long_title = "x".repeat(10_000);
        let items = [
            digest_item(EmailKind::EscalationNew, "<script>alert(1)</script>", 1),
            digest_item(
                EmailKind::EscalationNew,
                "first\r\nBcc: evil@example.test",
                2,
            ),
            digest_item(EmailKind::EscalationNew, "left\u{202e}right", 3),
            digest_item(EmailKind::EscalationNew, &long_title, 4),
        ];
        let tokens = [(EmailKind::EscalationNew, "token".to_owned())];
        let rendered = render_digest(
            &items,
            &DigestLinks {
                dashboard_base: "https://dashboard.example",
                tokens: &tokens,
            },
        );
        assert!(rendered
            .html
            .contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        assert!(!rendered.html.contains("<script>alert(1)</script>"));
        assert!(rendered.text.contains("first Bcc: evil@example.test"));
        assert!(!rendered.text.contains("first\r\nBcc:"));
        assert!(rendered.text.contains("leftright"));
        assert!(!rendered.html.contains('\u{202e}'));
        let expected_long = format!("{}…", "x".repeat(TITLE_MAX_CHARS));
        assert!(rendered.text.contains(&expected_long));
        assert!(rendered.html.contains(&expected_long));
    }

    #[test]
    fn digest_calls_do_not_share_titles_and_missing_tokens_do_not_panic() {
        let first_items = [digest_item(
            EmailKind::EscalationNew,
            "private digest title",
            1,
        )];
        let second_items = [digest_item(EmailKind::EscalationNew, "separate title", 2)];
        let first_token = [(EmailKind::EscalationNew, "first-token".to_owned())];
        let second_token = [(EmailKind::EscalationNew, "second-token".to_owned())];
        let first = render_digest(
            &first_items,
            &DigestLinks {
                dashboard_base: "https://dashboard.example",
                tokens: &first_token,
            },
        );
        let second = render_digest(
            &second_items,
            &DigestLinks {
                dashboard_base: "https://dashboard.example",
                tokens: &second_token,
            },
        );
        assert!(first.text.contains("private digest title"));
        assert!(first.html.contains("private digest title"));
        assert!(first.text.contains("first-token"));
        assert!(!second.text.contains("private digest title"));
        assert!(!second.html.contains("private digest title"));
        assert!(!second.text.contains("first-token"));
        assert!(!second.html.contains("first-token"));

        let no_tokens = render_digest(
            &first_items,
            &DigestLinks {
                dashboard_base: "https://dashboard.example",
                tokens: &[],
            },
        );
        assert!(no_tokens.headers.is_empty());
        assert!(!no_tokens.text.contains("Stop New escalation emails:"));
        assert!(!no_tokens.html.contains("Stop New escalation emails"));
    }
}
