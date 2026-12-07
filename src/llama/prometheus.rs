//! Line-oriented Prometheus parser. Kept dependency-free so the libFuzzer
//! harness can include this file without the rest of the crate.

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MetricSample {
    pub name: String,
    pub labels: Option<String>,
    pub value: f64,
}

pub(crate) fn parse_prometheus(input: &str) -> Vec<MetricSample> {
    let mut metrics = Vec::new();

    for line in input.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let name_end = line
            .find(|c: char| c == '{' || c.is_whitespace())
            .unwrap_or(line.len());
        let (name, rest) = line.split_at(name_end);
        if name.is_empty() {
            continue;
        }
        let (labels, rest) = if let Some(labels) = rest.trim_start().strip_prefix('{') {
            let mut quoted = false;
            let mut escaped = false;
            let Some(end) = labels.find(|c| {
                if escaped {
                    escaped = false;
                } else if quoted && c == '\\' {
                    escaped = true;
                } else if c == '"' {
                    quoted = !quoted;
                } else if c == '}' && !quoted {
                    return true;
                }
                false
            }) else {
                continue;
            };
            let (labels, rest) = labels.split_at(end);
            (
                (!labels.trim().is_empty()).then(|| labels.to_string()),
                &rest[1..],
            )
        } else {
            (None, rest)
        };
        if !rest.starts_with(char::is_whitespace) {
            continue;
        }
        let Some(value) = rest
            .split_whitespace()
            .next()
            .and_then(|raw| raw.parse::<f64>().ok())
        else {
            continue;
        };
        if !value.is_finite() {
            continue;
        }

        metrics.push(MetricSample {
            name: name.to_string(),
            labels,
            value,
        });
    }

    metrics
}

/// Decode one Prometheus label by its exact key.
pub(crate) fn metric_label(sample: &MetricSample, key: &str) -> Option<String> {
    let mut labels = sample.labels.as_deref()?;
    while !labels.trim().is_empty() {
        let (name, value, rest) = decode_label(labels)?;
        if name == key {
            return Some(value);
        }
        labels = rest;
    }
    None
}

/// Return a series identity that is independent of label order and spacing.
pub(crate) fn metric_series(sample: &MetricSample) -> Option<Vec<(String, String)>> {
    let mut labels = sample.labels.as_deref().unwrap_or_default();
    let mut series = Vec::new();
    while !labels.trim().is_empty() {
        let (name, value, rest) = decode_label(labels)?;
        series.push((name.to_owned(), value));
        labels = rest;
    }
    series.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    (!series.windows(2).any(|pair| pair[0].0 == pair[1].0)).then_some(series)
}

fn decode_label(labels: &str) -> Option<(&str, String, &str)> {
    let (name, value) = labels.split_once('=')?;
    let mut chars = value.trim_start().strip_prefix('"')?.chars();
    let mut decoded = String::new();
    loop {
        match chars.next()? {
            '"' => break,
            '\\' => match chars.next()? {
                'n' => decoded.push('\n'),
                c @ ('"' | '\\') => decoded.push(c),
                _ => return None,
            },
            c => decoded.push(c),
        }
    }
    let rest = chars.as_str().trim_start();
    let rest = if rest.is_empty() {
        rest
    } else {
        rest.strip_prefix(',')?
    };
    Some((name.trim(), decoded, rest))
}
