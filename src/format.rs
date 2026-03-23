//! Formatting Aha! JSON responses into human-readable text.

use serde_json::Value;

use crate::cache::CacheStats;

fn str_field(v: &Value, path: &[&str]) -> String {
    let mut current = v;
    for key in path {
        current = &current[key];
    }
    current.as_str().unwrap_or("(none)").to_string()
}

fn fmt_date(iso: &str) -> String {
    if iso.len() >= 10 {
        iso[..10].to_string()
    } else {
        iso.to_string()
    }
}

/// Strip HTML tags for plain text display.
fn strip_html(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                // Add newline after block elements
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    // Clean up excessive whitespace
    let lines: Vec<&str> = out.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).collect();
    lines.join("\n")
}

pub fn format_products(data: &Value) -> String {
    let products = match data["products"].as_array().or_else(|| data.as_array()) {
        Some(arr) => arr,
        None => return "No products found.".to_string(),
    };

    let mut lines = Vec::new();
    lines.push(format!("{:<20} {}", "PREFIX", "NAME"));
    lines.push(format!("{:<20} {}", "------", "----"));
    for p in products {
        let prefix = str_field(p, &["reference_prefix"]);
        let name = str_field(p, &["name"]);
        lines.push(format!("{prefix:<20} {name}"));
    }
    lines.join("\n")
}

pub fn format_ideas(data: &Value) -> String {
    let ideas = match data["ideas"].as_array() {
        Some(arr) => arr,
        None => return "No ideas found.".to_string(),
    };

    let pagination = &data["pagination"];
    let total = pagination["total_records"].as_u64().unwrap_or(0);
    let page = pagination["current_page"].as_u64().unwrap_or(1);

    if ideas.is_empty() {
        return "No ideas found.".to_string();
    }

    let mut lines = Vec::new();
    lines.push(format!("Ideas (page {page}, {total} total):\n"));

    for idea in ideas {
        let ref_num = str_field(idea, &["reference_num"]);
        let name = str_field(idea, &["name"]);
        let status = str_field(idea, &["workflow_status", "name"]);
        lines.push(format!("{ref_num:<20} {status:<20} {name}"));
    }

    lines.join("\n")
}

pub fn format_idea(data: &Value) -> String {
    let idea = if data["idea"].is_object() {
        &data["idea"]
    } else {
        data
    };

    let ref_num = str_field(idea, &["reference_num"]);
    let name = str_field(idea, &["name"]);
    let status = str_field(idea, &["workflow_status", "name"]);
    let created = idea["created_at"].as_str().map(fmt_date).unwrap_or_default();
    let updated = idea["updated_at"].as_str().map(fmt_date).unwrap_or_default();
    let url = str_field(idea, &["url"]);

    let description = idea["description"]["body"]
        .as_str()
        .map(strip_html)
        .unwrap_or_else(|| "(no description)".to_string());

    let mut out = String::new();
    out.push_str(&format!("Reference:  {ref_num}\n"));
    out.push_str(&format!("Name:       {name}\n"));
    out.push_str(&format!("Status:     {status}\n"));
    out.push_str(&format!("Created:    {created}\n"));
    out.push_str(&format!("Updated:    {updated}\n"));
    out.push_str(&format!("URL:        {url}\n"));

    // Categories/tags if present
    if let Some(categories) = idea["categories"].as_array() {
        if !categories.is_empty() {
            let cats: Vec<String> = categories
                .iter()
                .filter_map(|c| c["name"].as_str().map(String::from))
                .collect();
            out.push_str(&format!("Categories: {}\n", cats.join(", ")));
        }
    }

    out.push_str(&format!("\nDescription:\n{description}"));
    out
}

pub fn format_features(data: &Value) -> String {
    let features = match data["features"].as_array() {
        Some(arr) => arr,
        None => return "No features found.".to_string(),
    };

    let pagination = &data["pagination"];
    let total = pagination["total_records"].as_u64().unwrap_or(0);
    let page = pagination["current_page"].as_u64().unwrap_or(1);

    if features.is_empty() {
        return "No features found.".to_string();
    }

    let mut lines = Vec::new();
    lines.push(format!("Features (page {page}, {total} total):\n"));

    for feat in features {
        let ref_num = str_field(feat, &["reference_num"]);
        let name = str_field(feat, &["name"]);
        lines.push(format!("{ref_num:<20} {name}"));
    }

    lines.join("\n")
}

pub fn format_feature(data: &Value) -> String {
    let feat = if data["feature"].is_object() {
        &data["feature"]
    } else {
        data
    };

    let ref_num = str_field(feat, &["reference_num"]);
    let name = str_field(feat, &["name"]);
    let status = str_field(feat, &["workflow_status", "name"]);
    let created = feat["created_at"].as_str().map(fmt_date).unwrap_or_default();
    let updated = feat["updated_at"].as_str().map(fmt_date).unwrap_or_default();
    let url = str_field(feat, &["url"]);
    let release = str_field(feat, &["release", "name"]);
    let assignee = str_field(feat, &["assigned_to_user", "name"]);

    let description = feat["description"]["body"]
        .as_str()
        .map(strip_html)
        .unwrap_or_else(|| "(no description)".to_string());

    let mut out = String::new();
    out.push_str(&format!("Reference:  {ref_num}\n"));
    out.push_str(&format!("Name:       {name}\n"));
    out.push_str(&format!("Status:     {status}\n"));
    out.push_str(&format!("Release:    {release}\n"));
    out.push_str(&format!("Assignee:   {assignee}\n"));
    out.push_str(&format!("Created:    {created}\n"));
    out.push_str(&format!("Updated:    {updated}\n"));
    out.push_str(&format!("URL:        {url}\n"));

    // Jira integration link if present
    if let Some(integration) = feat["integration_fields"].as_array() {
        for field in integration {
            if let Some(name) = field["name"].as_str() {
                if name.to_lowercase().contains("jira") || name.to_lowercase().contains("key") {
                    let val = str_field(field, &["value"]);
                    out.push_str(&format!("Jira Link:  {val}\n"));
                }
            }
        }
    }

    out.push_str(&format!("\nDescription:\n{description}"));
    out
}

pub fn format_releases(data: &Value) -> String {
    let releases = match data["releases"].as_array() {
        Some(arr) => arr,
        None => return "No releases found.".to_string(),
    };

    if releases.is_empty() {
        return "No releases found.".to_string();
    }

    let mut lines = Vec::new();
    lines.push(format!("{:<20} {:<15} {:<15} {}", "REFERENCE", "STATUS", "DATE", "NAME"));
    lines.push(format!("{:<20} {:<15} {:<15} {}", "---------", "------", "----", "----"));

    for rel in releases {
        let ref_num = str_field(rel, &["reference_num"]);
        let name = str_field(rel, &["name"]);
        let date = rel["release_date"].as_str().map(fmt_date).unwrap_or_default();
        let status = if rel["released"].as_bool().unwrap_or(false) {
            "Released"
        } else {
            "Upcoming"
        };
        lines.push(format!("{ref_num:<20} {status:<15} {date:<15} {name}"));
    }

    lines.join("\n")
}

pub fn format_release(data: &Value) -> String {
    let rel = if data["release"].is_object() {
        &data["release"]
    } else {
        data
    };

    let ref_num = str_field(rel, &["reference_num"]);
    let name = str_field(rel, &["name"]);
    let date = rel["release_date"].as_str().map(fmt_date).unwrap_or_default();
    let released = rel["released"].as_bool().unwrap_or(false);
    let url = str_field(rel, &["url"]);

    let mut out = String::new();
    out.push_str(&format!("Reference:    {ref_num}\n"));
    out.push_str(&format!("Name:         {name}\n"));
    out.push_str(&format!("Release Date: {date}\n"));
    out.push_str(&format!("Released:     {}\n", if released { "Yes" } else { "No" }));
    out.push_str(&format!("URL:          {url}\n"));
    out
}

// ---------------------------------------------------------------------------
// Datastore formatters
// ---------------------------------------------------------------------------

pub fn format_status_counts(counts: &[(String, u64)]) -> String {
    if counts.is_empty() {
        return "No ideas in datastore. Run `rmaha sync full` first.".to_string();
    }

    let total: u64 = counts.iter().map(|(_, c)| c).sum();
    let mut lines = Vec::new();
    lines.push(format!("Ideas by status ({total} total):\n"));

    for (status, count) in counts {
        lines.push(format!("{count:>5}  {status}"));
    }

    lines.join("\n")
}

pub fn format_idea_rows(ideas: &[crate::datastore::IdeaRow]) -> String {
    if ideas.is_empty() {
        return "No ideas found.".to_string();
    }

    let mut lines = Vec::new();
    lines.push(format!("{} ideas:\n", ideas.len()));

    for idea in ideas {
        let date = if idea.updated_at.len() >= 10 {
            &idea.updated_at[..10]
        } else {
            &idea.updated_at
        };
        lines.push(format!(
            "{:<20} {:<20} {}  {}",
            idea.reference, idea.status, date, idea.name
        ));
    }

    lines.join("\n")
}

pub fn format_changelog(entries: &[crate::datastore::ChangeEntry]) -> String {
    if entries.is_empty() {
        return "No changes found in that date range.".to_string();
    }

    let mut lines = Vec::new();
    lines.push(format!("{} changes:\n", entries.len()));

    let mut current_date = String::new();
    for entry in entries {
        if entry.snapshot_date != current_date {
            if !current_date.is_empty() {
                lines.push(String::new());
            }
            current_date = entry.snapshot_date.clone();
            lines.push(format!("--- {} ---", current_date));
        }
        lines.push(format!(
            "  {:<20} {:<20} {}",
            entry.reference, entry.status, entry.name
        ));
    }

    lines.join("\n")
}

pub fn format_idea_history(reference: &str, entries: &[crate::datastore::HistoryEntry]) -> String {
    if entries.is_empty() {
        return format!("No history for {reference}. Run sync first or check the reference.");
    }

    let mut lines = Vec::new();
    lines.push(format!("History for {reference}:\n"));

    for entry in entries {
        lines.push(format!(
            "{}  {:<20} {}",
            entry.snapshot_date, entry.status, entry.name
        ));
    }

    lines.join("\n")
}

pub fn format_sync_status(status: &crate::datastore::SyncStatus) -> String {
    let mut lines = Vec::new();
    lines.push(format!("Ideas in datastore: {}", status.total_ideas));
    lines.push(format!("History entries:    {}", status.history_entries));
    lines.push(format!(
        "Last sync:          {}",
        status.last_sync.as_deref().unwrap_or("never")
    ));
    lines.push(format!(
        "Oldest history:     {}",
        status.oldest_history.as_deref().unwrap_or("none")
    ));
    lines.join("\n")
}

// ---------------------------------------------------------------------------
// Cache formatters
// ---------------------------------------------------------------------------

pub fn format_cache_stats(stats: &CacheStats) -> String {
    let mut lines = Vec::new();
    lines.push(format!(
        "Cache entries: {} total ({} fresh, {} stale)",
        stats.total_entries, stats.fresh_entries, stats.stale_entries
    ));
    lines.push(format!("Database size: {} KB", stats.db_size_bytes / 1024));

    if !stats.categories.is_empty() {
        lines.push(String::new());
        lines.push("By category:".to_string());
        for (cat, count) in &stats.categories {
            lines.push(format!("  {cat}: {count}"));
        }
    }

    lines.join("\n")
}
