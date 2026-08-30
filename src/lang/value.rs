//! What a GOMTalk expression evaluates to.
//!
//! The language is meant for people who do not program, so it does not ask
//! them to think about types. `"5" + 1` is 6 and `5 & " apples"` is
//! `"5 apples"`: a value is whatever it needs to be for what is being done
//! with it, and only says no when there is no sensible reading at all.

use std::fmt;

use crate::db::object::Dbref;

/// A value in a running script.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    /// The absence of an answer, which is what an unset variable holds.
    Nothing,
    Number(f64),
    Text(String),
    /// An object, which is what most of the world's verbs actually want.
    Object(Dbref),
    Boolean(bool),
}

impl Value {
    pub fn text(t: impl Into<String>) -> Value {
        Value::Text(t.into())
    }

    /// What this value looks like when said aloud.
    ///
    /// Whole numbers lose their decimal point, because `you have 3 coins`
    /// reads better than `you have 3 coins`.
    pub fn as_text(&self) -> String {
        match self {
            Value::Nothing => String::new(),
            Value::Number(n) if n.fract() == 0.0 && n.abs() < 1e15 => format!("{}", *n as i64),
            Value::Number(n) => format!("{n}"),
            Value::Text(t) => t.clone(),
            Value::Object(d) => d.to_string(),
            Value::Boolean(b) => (if *b { "yes" } else { "no" }).to_string(),
        }
    }

    /// This value as a number, if it can sensibly be read as one.
    pub fn as_number(&self) -> Option<f64> {
        match self {
            Value::Number(n) => Some(*n),
            Value::Text(t) => t.trim().parse().ok(),
            Value::Boolean(b) => Some(if *b { 1.0 } else { 0.0 }),
            Value::Object(d) => Some(d.as_i64() as f64),
            Value::Nothing => None,
        }
    }

    /// This value as an object, if it names one.
    pub fn as_object(&self) -> Option<Dbref> {
        match self {
            Value::Object(d) => Some(*d),
            // `#7` written in a script arrives as text if it has been through a
            // variable, so both readings are accepted.
            Value::Text(t) if t.trim().starts_with('#') => t.trim().parse().ok(),
            Value::Number(n) if n.fract() == 0.0 => Some(Dbref(*n as i64)),
            _ => None,
        }
    }

    /// Whether this counts as true.
    ///
    /// `yes` and `true` are true, `no` and `false` are false, zero is false,
    /// and empty text is false. Anything else present is true.
    pub fn is_true(&self) -> bool {
        match self {
            Value::Nothing => false,
            Value::Boolean(b) => *b,
            Value::Number(n) => *n != 0.0,
            Value::Object(d) => d.is_valid(),
            Value::Text(t) => match t.trim().to_lowercase().as_str() {
                "" | "no" | "false" | "0" => false,
                _ => true,
            },
        }
    }

    /// A name for this kind of value, for error messages.
    pub fn kind(&self) -> &'static str {
        match self {
            Value::Nothing => "nothing",
            Value::Number(_) => "a number",
            Value::Text(_) => "some text",
            Value::Object(_) => "an object",
            Value::Boolean(_) => "yes or no",
        }
    }

    /// Are two values the same?
    ///
    /// Compared as numbers when both read as numbers, so `"5"` and `5` are
    /// equal; otherwise as text, ignoring case, because a world's names are
    /// not case-sensitive anywhere else either.
    pub fn same_as(&self, other: &Value) -> bool {
        if let (Some(a), Some(b)) = (self.as_number(), other.as_number())
            && !matches!(self, Value::Text(_) if self.as_number().is_none())
        {
            return a == b;
        }
        self.as_text().eq_ignore_ascii_case(&other.as_text())
    }

    /// Order two values, as numbers if both read as numbers.
    pub fn compare(&self, other: &Value) -> std::cmp::Ordering {
        if let (Some(a), Some(b)) = (self.as_number(), other.as_number()) {
            return a.partial_cmp(&b).unwrap_or(std::cmp::Ordering::Equal);
        }
        self.as_text()
            .to_lowercase()
            .cmp(&other.as_text().to_lowercase())
    }

    /// Does this value contain the other?
    pub fn contains(&self, other: &Value) -> bool {
        self.as_text()
            .to_lowercase()
            .contains(&other.as_text().to_lowercase())
    }
}

impl fmt::Display for Value {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_text())
    }
}

impl From<&str> for Value {
    fn from(t: &str) -> Self {
        Value::Text(t.to_string())
    }
}

impl From<String> for Value {
    fn from(t: String) -> Self {
        Value::Text(t)
    }
}

impl From<f64> for Value {
    fn from(n: f64) -> Self {
        Value::Number(n)
    }
}

impl From<Dbref> for Value {
    fn from(d: Dbref) -> Self {
        Value::Object(d)
    }
}

impl From<bool> for Value {
    fn from(b: bool) -> Self {
        Value::Boolean(b)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_whole_number_loses_its_decimal_point() {
        // "you have 3 coins" reads better than "you have 3.0 coins".
        assert_eq!(Value::Number(3.0).as_text(), "3");
        assert_eq!(Value::Number(3.5).as_text(), "3.5");
        assert_eq!(Value::Number(-2.0).as_text(), "-2");
    }

    #[test]
    fn text_that_looks_like_a_number_reads_as_one() {
        assert_eq!(Value::text("5").as_number(), Some(5.0));
        assert_eq!(Value::text(" 5.5 ").as_number(), Some(5.5));
        assert_eq!(Value::text("five").as_number(), None);
        assert_eq!(Value::Nothing.as_number(), None);
    }

    #[test]
    fn an_object_can_be_written_several_ways() {
        assert_eq!(Value::Object(Dbref(7)).as_object(), Some(Dbref(7)));
        assert_eq!(Value::text("#7").as_object(), Some(Dbref(7)));
        assert_eq!(Value::text(" #7 ").as_object(), Some(Dbref(7)));
        assert_eq!(Value::Number(7.0).as_object(), Some(Dbref(7)));
        assert_eq!(Value::text("Lamp").as_object(), None);
    }

    #[test]
    fn truth_reads_the_way_a_person_would_say_it() {
        for truthy in [
            Value::Boolean(true),
            Value::Number(1.0),
            Value::text("yes"),
            Value::text("YES"),
            Value::text("true"),
            Value::text("anything"),
            Value::Object(Dbref(7)),
        ] {
            assert!(truthy.is_true(), "{truthy:?} should be true");
        }
        for falsy in [
            Value::Nothing,
            Value::Boolean(false),
            Value::Number(0.0),
            Value::text(""),
            Value::text("  "),
            Value::text("no"),
            Value::text("NO"),
            Value::text("false"),
            Value::text("0"),
            Value::Object(Dbref::NOTHING),
        ] {
            assert!(!falsy.is_true(), "{falsy:?} should be false");
        }
    }

    #[test]
    fn numbers_and_the_text_of_numbers_are_the_same_thing() {
        assert!(Value::Number(5.0).same_as(&Value::text("5")));
        assert!(Value::text("5").same_as(&Value::Number(5.0)));
        assert!(Value::Number(5.0).same_as(&Value::Number(5.0)));
    }

    #[test]
    fn text_is_compared_without_regard_to_case() {
        // A world's names are not case-sensitive anywhere else either.
        assert!(Value::text("Lamp").same_as(&Value::text("lamp")));
        assert!(!Value::text("Lamp").same_as(&Value::text("Lantern")));
    }

    #[test]
    fn ordering_reads_as_numbers_when_it_can() {
        use std::cmp::Ordering;
        assert_eq!(Value::Number(2.0).compare(&Value::Number(10.0)), Ordering::Less);
        // And not as text, where "10" would come before "2".
        assert_eq!(Value::text("2").compare(&Value::text("10")), Ordering::Less);
        assert_eq!(Value::text("apple").compare(&Value::text("banana")), Ordering::Less);
    }

    #[test]
    fn containing_ignores_case() {
        assert!(Value::text("Brass Lamp").contains(&Value::text("lamp")));
        assert!(!Value::text("Brass Lamp").contains(&Value::text("lantern")));
    }

    #[test]
    fn nothing_says_nothing() {
        assert_eq!(Value::Nothing.as_text(), "");
        assert_eq!(Value::Nothing.kind(), "nothing");
        assert!(!Value::Nothing.is_true());
    }
}
