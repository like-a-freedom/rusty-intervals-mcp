//! HTML rendering for the token administration UI: the page shell, the
//! three page bodies, and the page-local assets inlined via `PreEscaped`.

use maud::{DOCTYPE, Markup, PreEscaped, html};

use crate::token_registry::TokenRecord;

use super::session::{Flash, FlashKind};

/// Page-local JavaScript.
///
/// Rendered via `PreEscaped`: browsers do not decode HTML entities inside
/// `<script>`, so an escaped payload is a syntax error and never runs.
const INLINE_SCRIPT: &str = include_str!("../../static/auth-ui-inline.js");

/// Page-local CSS, layered on top of `maud-ui.css`.
///
/// Rendered via `PreEscaped` for the same reason as `INLINE_SCRIPT`.
const INLINE_STYLE: &str = include_str!("../../static/auth-ui-inline.css");

// ── HTML shell ───────────────────────────────────────────────────────────

pub(super) fn page_shell(
    title: &str,
    page: &str,
    body: Markup,
    flash: Option<Flash>,
    base: &str,
) -> Markup {
    fn nav_link(label: &str, path: &str, current: &str, base: &str) -> Markup {
        let href = format!("{base}{path}");
        // `aria-current` is the single source of truth for the active state, so
        // the visual highlight and the announced state can never disagree.
        if href == current {
            html! {
                li {
                    a.nav-link href=(href) aria-current="page" { (label) }
                }
            }
        } else {
            html! {
                li {
                    a.nav-link href=(href) { (label) }
                }
            }
        }
    }
    let current = format!("{base}{page}");
    html! {
        (DOCTYPE)
        html lang="en" {
            head {
                meta charset="utf-8";
                meta name="viewport" content="width=device-width, initial-scale=1";
                // Tell the UA to paint the dark surface before CSS loads, and
                // let the OS light/dark preference reach the theme tokens.
                meta name="color-scheme" content="dark light";
                link rel="icon" href="data:,";
                title { (title) " — Intervals.icu MCP" }
                link rel="stylesheet" href=(format!("{base}/ui/static/css"));
                // `PreEscaped`: browsers do not decode HTML entities inside
                // <script>/<style>, so escaping here would ship a syntax error
                // and the flash banner's query string would survive a refresh.
                script { (PreEscaped(INLINE_SCRIPT)) }
                style { (PreEscaped(INLINE_STYLE)) }
            }
            body {
                header.nav-bar {
                    a.brand href=(format!("{base}/ui")) { "Intervals.icu MCP" }
                    nav aria-label="Primary" {
                        ul.nav-list {
                            (nav_link("Home", "/ui", &current, base))
                            (nav_link("Tokens", "/ui/tokens", &current, base))
                        }
                    }
                }
                main #main {
                    h1.visually-hidden { (title) }
                    @if let Some(ref msg) = flash {
                        @match msg.kind {
                            FlashKind::Error => .flash-banner.error-alert role="alert" { (msg.message.clone()) },
                            FlashKind::Success => .flash-banner.success-alert role="status" aria-live="polite" { (msg.message.clone()) },
                        }
                    }
                    .mui-container {
                        (body)
                    }
                }
            }
        }
    }
}

pub(super) fn render_home_body(csrf: &str, base: &str) -> Markup {
    use maud_ui::primitives::{button, card, field, input};

    html! {
        div.ui-narrow {
            (card::render(card::Props {
                title: Some("MCP Server Token".into()),
                description: Some("Enter your Intervals.icu credentials to generate an API token".into()),
                children: html! {
                    form method="POST" action=(format!("{base}/ui/token")) {
                        input type="hidden" name="_csrf" value=(csrf);
                        div.card-fields {
                        (field::render(field::Props {
                            label: "Athlete ID".into(),
                            id: "athlete_id".into(),
                            required: true,
                            children: html! {
                                // `id` must match the label's `for`; without it the
                                // control has no accessible name (WCAG 4.1.2).
                                (input::render(input::Props {
                                    id: "athlete_id".into(),
                                    name: "athlete_id".into(),
                                    placeholder: "e.g. i123456".into(),
                                    required: true,
                                    ..Default::default()
                                }))
                            },
                            ..Default::default()
                        }))
                        (field::render(field::Props {
                            label: "API Key".into(),
                            id: "api_key".into(),
                            required: true,
                            children: html! {
                                // `id` must match the label's `for`; without it the
                                // control has no accessible name (WCAG 4.1.2).
                                (input::render(input::Props {
                                    id: "api_key".into(),
                                    name: "api_key".into(),
                                    input_type: input::InputType::Password,
                                    placeholder: "Your Intervals.icu API key".into(),
                                    required: true,
                                    ..Default::default()
                                }))
                            },
                            ..Default::default()
                        }))
                        div.mui-field {
                            label.mui-field__label for="ttl_days" {
                                "Token TTL"
                                span.field-hint { "How long the token will be valid." }
                            }
                            select.ttl-select name="ttl_days" id="ttl_days" {
                                option value="1" { "1 day" }
                                option value="7" { "7 days" }
                                option value="30" selected { "30 days (default)" }
                                option value="90" { "90 days" }
                                option value="180" { "180 days" }
                                option value="365" { "1 year" }
                                option value="1825" { "5 years" }
                                option value="3650" { "10 years" }
                            }
                        }
                        div.form-actions {
                            (button::render(button::Props {
                                label: "Generate Token".into(),
                                button_type: "submit",
                                variant: button::Variant::Primary,
                                ..Default::default()
                            }))
                        }
                        }
                    }
                },
                ..Default::default()
            }))
        }
    }
}

pub(super) fn format_datetime(rfc3339: &str) -> String {
    if let Ok(dt) = chrono::DateTime::parse_from_rfc3339(rfc3339) {
        dt.format("%d %b %Y %H:%M").to_string()
    } else {
        rfc3339.to_string()
    }
}

/// Test seam: the page-local stylesheet, so visual tests measure real CSS
/// instead of a hand-copied copy that can silently drift.
#[doc(hidden)]
pub fn inline_style_for_test() -> &'static str {
    INLINE_STYLE
}

/// Test seam: render the post-creation page without needing network access.
#[doc(hidden)]
pub fn render_token_success_for_test(
    token: &str,
    athlete_id: &str,
    expiry_formatted: &str,
    ttl_label: &str,
    base: &str,
) -> String {
    render_token_success(token, athlete_id, expiry_formatted, ttl_label, base).into_string()
}

pub(super) fn render_token_success(
    token: &str,
    athlete_id: &str,
    expiry_formatted: &str,
    ttl_label: &str,
    base: &str,
) -> Markup {
    use maud_ui::primitives::card;

    let card_content = card::render(card::Props {
        title: Some("Token Generated".into()),
        description: Some("Copy this token now — you won't see it again.".into()),
        children: html! {
            // `readonly` textarea: the token stays selectable and gets native
            // select-all + long-press-to-copy, which is the only copy path that
            // works outside a secure context (plain-HTTP self-hosting).
            div class="token-display" {
                textarea #generated-token class="token-display__value" readonly spellcheck="false" {
                    (token)
                }
                // Copy feedback sits in the same top strip as the button, so the
                // confirmation reads immediately left of the icon instead of on
                // a line of its own below the field.
                span #copy-status.copy-status role="status" aria-live="polite" {}
                button.copy-btn type="button" data-clipboard=(token) aria-label="Copy token to clipboard" {
                    svg xmlns="http://www.w3.org/2000/svg" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false" {
                        rect x="8" y="2" width="8" height="4" rx="1" ry="1" {}
                        path d="M16 4h2a2 2 0 0 1 2 2v14a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V6a2 2 0 0 1 2-2h2" {}
                    }
                    span.visually-hidden { "Copy token" }
                }
            }
            dl.token-info-grid {
                dt { "Athlete ID" }
                dd { (athlete_id) }
                dt { "TTL" }
                dd { (ttl_label) }
                dt { "Expires" }
                dd { (expiry_formatted) }
            }
            div.token-actions {
                a.btn-reset href=(format!("{base}/ui")) { "Back to Home" }
                a.btn-primary href=(format!("{base}/ui/tokens")) { "View All Tokens" }
            }
        },
        ..Default::default()
    });
    html! {
        div.ui-narrow {
            (card_content)
        }
    }
}

fn sort_href(
    sort_field: &str,
    current_sort: &Option<String>,
    current_order: &Option<String>,
    base: &str,
) -> String {
    let is_current = current_sort.as_deref() == Some(sort_field);
    let new_order = if is_current && current_order.as_deref() != Some("desc") {
        "desc"
    } else {
        "asc"
    };
    format!("{base}/ui/tokens?sort={sort_field}&order={new_order}")
}

fn sort_arrow(
    sort_field: &str,
    current_sort: &Option<String>,
    current_order: &Option<String>,
) -> &'static str {
    if current_sort.as_deref() == Some(sort_field) {
        if current_order.as_deref() == Some("desc") {
            " ▼"
        } else {
            " ▲"
        }
    } else {
        ""
    }
}

pub(super) fn render_token_list(
    tokens: &[TokenRecord],
    csrf: &str,
    current_sort: &Option<String>,
    current_order: &Option<String>,
    base: &str,
    athlete_filter: Option<&str>,
) -> Markup {
    use maud_ui::primitives::{badge, button, card};

    fn th_link(
        label: &str,
        field: &str,
        current_sort: &Option<String>,
        current_order: &Option<String>,
        base: &str,
    ) -> Markup {
        let arrow = sort_arrow(field, current_sort, current_order);
        let active = current_sort.as_deref() == Some(field);
        let dir = match current_order.as_deref() {
            Some("desc") if active => "descending",
            Some(_) if active => "ascending",
            _ => "none",
        };
        html! {
            th.mui-table__th scope="col" aria-sort=(dir) {
                a.sort-link href=(sort_href(field, current_sort, current_order, base)) {
                    (label)
                    span.sort-arrow aria-hidden="true" { (arrow) }
                    span.visually-hidden {
                        @if active {
                            " (sorted)"
                        } @else {
                            " (sort)"
                        }
                    }
                }
            }
        }
    }

    let table_card = card::render(card::Props {
        title: Some("Active Tokens".into()),
        description: Some(match athlete_filter {
            Some(athlete) => format!("Tokens issued for {athlete}."),
            None => "Tokens issued by this server.".to_string(),
        }),
        children: html! {
            @if tokens.is_empty() {
                // The registry is the inventory, so an empty list means either a
                // filter that matched nothing or an empty registry — never a
                // lost session. Both states offer the real next step.
                div.empty-state {
                    span.empty-state__icon aria-hidden="true" {
                        svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"
                            viewBox="0 0 24 24" fill="none" stroke="currentColor"
                            stroke-width="1.75" stroke-linecap="round" stroke-linejoin="round" {
                            path d="M20 13a8 8 0 1 1-3.6-6.7" {}
                            polyline points="9 11 12 14 22 4" {}
                        }
                    }
                    @if let Some(athlete) = athlete_filter {
                        p.empty-state__title { "No tokens for this athlete" }
                        p.empty-state__body {
                            "No tokens are recorded for " (athlete) "."
                        }
                    } @else {
                        p.empty-state__title { "No tokens yet" }
                        p.empty-state__body {
                            "No API tokens have been issued by this server yet."
                        }
                    }
                    div.empty-state__action {
                        a class="btn-primary" href=(format!("{base}/ui")) {
                            "Create a Token"
                        }
                    }
                }
            } @else {
                div.mui-table-wrapper {
                    table.mui-table {
                        caption.visually-hidden { "Tokens issued by this server." }
                        thead {
                            tr {
                                (th_link("Athlete ID", "athlete", current_sort, current_order, base))
                                (th_link("Issued", "issued", current_sort, current_order, base))
                                (th_link("Expires", "expires", current_sort, current_order, base))
                                (th_link("Status", "status", current_sort, current_order, base))
                                th.mui-table__th scope="col" { "Action" }
                            }
                        }
                        tbody {
                            @for t in tokens {
                                tr.mui-table__row {
                                    @let issued_fmt = format_datetime(&t.issued_at);
                                    @let expires_fmt = format_datetime(&t.expires_at);
                                    td.mui-table__td { (t.athlete_id) }
                                    td.mui-table__td { (issued_fmt) }
                                    td.mui-table__td { (expires_fmt) }
                                    td.mui-table__td {
                                        @if t.revoked {
                                            (badge::render(badge::Props { label: "Revoked".into(), variant: badge::Variant::Danger, ..Default::default() }))
                                        } @else {
                                            (badge::render(badge::Props { label: "Active".into(), variant: badge::Variant::Success, ..Default::default() }))
                                        }
                                    }
                                    td.mui-table__td {
                                        @if !t.revoked {
                                            // Irreversible: revoking breaks every MCP
                                            // client using this token. Confirm before
                                            // acting rather than after.
                                            form method="POST"
                                                action=(format!("{base}/ui/revoke/{}", t.jti))
                                                data-confirm="Revoke this token?\n\nAny MCP client using it will stop working immediately. This cannot be undone."
                                            {
                                                input type="hidden" name="_csrf" value=(csrf);
                                                (button::render(button::Props {
                                                    label: "Revoke".into(),
                                                    variant: button::Variant::Danger,
                                                    size: button::Size::Sm,
                                                    button_type: "submit",
                                                    ..Default::default()
                                                }))
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        },
        ..Default::default()
    });
    html! {
        div.ui-measure { (table_card) }
    }
}
