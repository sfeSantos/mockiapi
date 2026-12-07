use std::borrow::{Borrow, Cow};
use std::collections::HashMap;
use std::fmt::Write;
use std::time::{SystemTime, UNIX_EPOCH};
use serde::Deserialize;
use serde_json::value::RawValue;

/// The values a template can refer to, by name.
///
/// Names and values are borrowed from the route and from the request wherever they need no
/// decoding, so gathering them copies as little as it can.
pub type Variables<'request> = HashMap<Cow<'request, str>, Cow<'request, str>>;

const OPEN: &str = "{{";
const CLOSE: &str = "}}";

/// Replaces `{{name}}` placeholders in a response template.
///
/// - `{{timestamp}}` becomes the current UTC time.
/// - Any other name is looked up in `variables`.
/// - A placeholder with no value is left as it is.
///
/// The template is walked once and the result is written into a single buffer.
pub fn replace_variables(template: &str, variables: &Variables<'_>) -> String {
    rewrite_placeholders(template, |output, name| push_value(output, name, variables))
}

/// Writes a number over every placeholder of a template, a digit for each byte, so that
/// the result is as long as the template and everything else sits at the same offset.
///
/// A template whose bare placeholders stand where a value goes, as in `"id": {{id}}`,
/// becomes JSON this way, and can be read as JSON to find where its parts are.
pub(crate) fn mask_placeholders(template: &str) -> String {
    rewrite_placeholders(template, |output, name| {
        output.extend(std::iter::repeat_n('1', OPEN.len() + name.len() + CLOSE.len()));
    })
}

/// Copies a template, calling `write` with the name of each placeholder to write what
/// goes in its place.
fn rewrite_placeholders(template: &str, mut write: impl FnMut(&mut String, &str)) -> String {
    let mut output = String::with_capacity(template.len());
    let mut remaining = template;

    while let Some(start) = remaining.find(OPEN) {
        let after_open = &remaining[start + OPEN.len()..];
        let name = after_open
            .find(CLOSE)
            .map(|end| &after_open[..end])
            .filter(|name| is_variable_name(name));

        output.push_str(&remaining[..start]);

        match name {
            Some(name) => {
                write(&mut output, name);
                remaining = &after_open[name.len() + CLOSE.len()..];
            }
            // Not a placeholder: keep one brace and look again from the next character,
            // so the inner pair of `{{{name}}}` is still found.
            None => {
                output.push('{');
                remaining = &remaining[start + 1..];
            }
        }
    }

    output.push_str(remaining);

    output
}

fn is_variable_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|character| character.is_alphanumeric() || character == '_')
}

fn push_value(output: &mut String, name: &str, variables: &Variables<'_>) {
    match (name, variables.get(name)) {
        ("timestamp", _) => push_timestamp(output, SystemTime::now()),
        (_, Some(value)) => output.push_str(value),
        (_, None) => {
            output.push_str(OPEN);
            output.push_str(name);
            output.push_str(CLOSE);
        }
    }
}

/// JSON text, borrowed from where it was read unless it has an escape to resolve.
#[derive(Deserialize, PartialEq, Eq, Hash)]
pub(crate) struct Text<'json>(#[serde(borrow)] pub(crate) Cow<'json, str>);

/// Lets a map keyed by `Text` be searched with a plain `&str`. The derived `Hash` and `Eq`
/// are those of the text itself, as `Borrow` asks.
impl Borrow<str> for Text<'_> {
    fn borrow(&self) -> &str {
        &self.0
    }
}

/// The top-level fields of a JSON object, or nothing when the text is not one.
///
/// Only the names are parsed. What a field holds is checked to be JSON and kept as the
/// text that was written, so a large nested value is never built into a tree.
pub(crate) fn json_fields(json: &[u8]) -> Option<HashMap<Text<'_>, &RawValue>> {
    serde_json::from_slice(json).ok()
}

/// Reads the top-level fields of a JSON object body. Any other body adds nothing.
pub(crate) fn insert_body_fields<'body>(body: &'body [u8], variables: &mut Variables<'body>) {
    let Some(fields) = json_fields(body) else {
        return;
    };

    for (name, value) in fields {
        variables.insert(name.0, field_text(value));
    }
}

/// A string is given without its quotes. Anything else is given as it was written.
pub(crate) fn field_text(value: &RawValue) -> Cow<'_, str> {
    let written = value.get();

    if !written.starts_with('"') {
        return Cow::Borrowed(written);
    }

    serde_json::from_str::<Text>(written).map_or(Cow::Borrowed(written), |text| text.0)
}

const SECONDS_IN_A_DAY: u64 = 86_400;

/// Writes a moment as RFC 3339 in UTC, such as `2026-11-29T20:59:00.123456789+00:00`.
///
/// A clock set before 1970 is written as the start of 1970.
fn push_timestamp(output: &mut String, moment: SystemTime) {
    let since_epoch = moment.duration_since(UNIX_EPOCH).unwrap_or_default();
    let (year, month, day) = civil_date(since_epoch.as_secs() / SECONDS_IN_A_DAY);
    let second_of_day = since_epoch.as_secs() % SECONDS_IN_A_DAY;
    let (hour, minute, second) = (second_of_day / 3_600, second_of_day / 60 % 60, second_of_day % 60);
    let nanos = since_epoch.subsec_nanos();

    // Writing to a `String` cannot fail.
    let _ = write!(output, "{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{nanos:09}+00:00");
}

/// The year, month and day of a count of days since 1970-01-01, in the Gregorian calendar.
///
/// This is the `civil_from_days` algorithm of Howard Hinnant, which counts in eras of 400
/// years starting on a 1st of March, so the leap day is the last day of a year.
fn civil_date(days_since_epoch: u64) -> (u64, u64, u64) {
    const DAYS_IN_AN_ERA: u64 = 146_097;
    const DAYS_FROM_YEAR_ZERO_TO_EPOCH: u64 = 719_468;

    let days = days_since_epoch + DAYS_FROM_YEAR_ZERO_TO_EPOCH;
    let era = days / DAYS_IN_AN_ERA;
    let day_of_era = days % DAYS_IN_AN_ERA;
    let year_of_era = (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_from_march = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_from_march + 2) / 5 + 1;
    let month = if month_from_march < 10 { month_from_march + 3 } else { month_from_march - 9 };
    let year = year_of_era + era * 400 + u64::from(month <= 2);

    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use chrono::{DateTime, SecondsFormat, Utc};

    fn variables<'pairs>(pairs: &[(&'pairs str, &'pairs str)]) -> Variables<'pairs> {
        pairs
            .iter()
            .map(|(name, value)| (Cow::Borrowed(*name), Cow::Borrowed(*value)))
            .collect()
    }

    fn body_fields(body: &[u8]) -> Variables<'_> {
        let mut variables = Variables::new();
        insert_body_fields(body, &mut variables);

        variables
    }

    fn timestamp(moment: SystemTime) -> String {
        let mut output = String::new();
        push_timestamp(&mut output, moment);

        output
    }

    #[test]
    fn timestamp_is_the_date_and_time_chrono_writes() {
        // The epoch, a leap day, the last second of a year, the first of a century that is
        // not a leap year, and a date far ahead.
        let seconds = [0, 951_782_400, 1_709_251_199, 1_735_689_599, 4_107_542_400, 32_503_680_000];

        for seconds in seconds {
            let moment = UNIX_EPOCH + Duration::new(seconds, 123_456_789);
            let expected = DateTime::<Utc>::from(moment).to_rfc3339_opts(SecondsFormat::Nanos, false);

            assert_eq!(timestamp(moment), expected);
        }
    }

    #[test]
    fn timestamp_keeps_nine_digits_for_a_whole_second() {
        assert_eq!(timestamp(UNIX_EPOCH + Duration::from_secs(86_400)), "1970-01-02T00:00:00.000000000+00:00");
    }

    #[test]
    fn replaces_known_variables() {
        let replaced = replace_variables(
            r#"{"id":"{{id}}","greeting":"Hello, {{name}}!"}"#,
            &variables(&[("id", "123"), ("name", "John")]),
        );

        assert_eq!(replaced, r#"{"id":"123","greeting":"Hello, John!"}"#);
    }

    #[test]
    fn leaves_unknown_variables_untouched() {
        let replaced = replace_variables("{{known}} and {{unknown}}", &variables(&[("known", "yes")]));

        assert_eq!(replaced, "yes and {{unknown}}");
    }

    #[test]
    fn replaces_the_timestamp() {
        let replaced = replace_variables("{{timestamp}}", &Variables::new());

        assert!(DateTime::parse_from_rfc3339(&replaced).is_ok());
    }

    #[test]
    fn ignores_braces_that_are_not_placeholders() {
        let known = variables(&[("name", "John")]);

        assert_eq!(replace_variables("{{ name }} {{}} {{a-b}}", &known), "{{ name }} {{}} {{a-b}}");
        assert_eq!(replace_variables("{{name", &known), "{{name");
        assert_eq!(replace_variables("{{{name}}}", &known), "{John}");
        assert_eq!(replace_variables("{{x {{name}}", &known), "{{x John");
    }

    #[test]
    fn keeps_text_that_is_not_ascii() {
        let replaced = replace_variables("Olá, {{nome}} ✓", &variables(&[("nome", "João")]));

        assert_eq!(replaced, "Olá, João ✓");
    }

    #[test]
    fn template_without_placeholders_is_returned_as_is() {
        assert_eq!(replace_variables(r#"{"plain":true}"#, &Variables::new()), r#"{"plain":true}"#);
    }

    #[test]
    fn mask_is_as_long_as_the_template_and_moves_nothing() {
        let template = r#"{"id": {{id}}, "olá": "{{nome}} ✓", "{{não}}": {{ no }} {{{x}}}"#;
        let masked = mask_placeholders(template);

        assert_eq!(masked, r#"{"id": 111111, "olá": "11111111 ✓", "11111111": {{ no }} {11111}"#);
        assert_eq!(masked.len(), template.len());
    }

    #[test]
    fn reads_the_fields_of_a_json_object() {
        let variables = body_fields(br#"{"name":"John","age":30,"admin":true,"tags":["a"]}"#);

        assert_eq!(variables["name"], "John");
        assert_eq!(variables["age"], "30");
        assert_eq!(variables["admin"], "true");
        assert_eq!(variables["tags"], r#"["a"]"#);
    }

    #[test]
    fn string_field_loses_its_quotes_and_its_escapes() {
        let variables = body_fields(br#"{"plain":"John","escaped":"line\nbreak \"quoted\" \u00e9","na\u006de":"x"}"#);

        assert_eq!(variables["plain"], "John");
        assert_eq!(variables["escaped"], "line\nbreak \"quoted\" \u{e9}");
        assert_eq!(variables["name"], "x");
    }

    #[test]
    fn nested_field_is_kept_as_the_body_wrote_it() {
        let variables = body_fields(br#"{"profile": { "age": 30 }, "none": null}"#);

        assert_eq!(variables["profile"], r#"{ "age": 30 }"#);
        assert_eq!(variables["none"], "null");
    }

    #[test]
    fn body_that_stops_being_json_adds_nothing() {
        assert!(body_fields(br#"{"name":"John","age":}"#).is_empty());
    }

    #[test]
    fn ignores_a_body_that_is_not_a_json_object() {
        assert!(body_fields(b"").is_empty());
        assert!(body_fields(b"plain text").is_empty());
        assert!(body_fields(b"[1,2,3]").is_empty());
    }
}
