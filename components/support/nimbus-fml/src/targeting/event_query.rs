// This Source Code Form is subject to the terms of the Mozilla Public
// License, v. 2.0. If a copy of the MPL was not distributed with this
// file, You can obtain one at http://mozilla.org/MPL/2.0/.

use jexl_parser::{Parser, ast::Expression};

const INTERVALS: &[&str] = &["Minutes", "Hours", "Days", "Weeks", "Months", "Years"];

struct Transform {
    name: &'static str,
    min_args: usize,
    max_args: usize,
}

// Accepts what both the evaluator and the stateful `validate_query` accept.
const TRANSFORMS: &[Transform] = &[
    Transform {
        name: "eventSum",
        min_args: 2,
        max_args: 3,
    },
    Transform {
        name: "eventCountNonZero",
        min_args: 2,
        max_args: 3,
    },
    Transform {
        name: "eventAveragePerNonZeroInterval",
        min_args: 2,
        max_args: 3,
    },
    Transform {
        name: "eventLastSeen",
        min_args: 2,
        max_args: 2,
    },
];

pub(crate) fn validate(query: &str) -> Result<(), String> {
    let expr = Parser::parse(query).map_err(|e| format!("`{query}` is not valid JEXL: {e}"))?;
    let Expression::Transform {
        name,
        subject,
        args,
    } = expr
    else {
        return Err(format!(
            "`{query}` must be a single event transform, like `'event'|eventSum('Days', 7, 0)`"
        ));
    };

    let Some(transform) = TRANSFORMS.iter().find(|t| t.name == name) else {
        let known: Vec<_> = TRANSFORMS.iter().map(|t| t.name).collect();
        return Err(format!(
            "unknown event transform `{name}`; expected one of {}",
            known.join(", ")
        ));
    };

    match *subject {
        Expression::String(ref event) if !event.is_empty() => {}
        _ => return Err("the event id must be a non-empty string literal".into()),
    }

    let args = args.unwrap_or_default();
    if args.len() < transform.min_args || args.len() > transform.max_args {
        return Err(format!(
            "`{name}` takes {} to {} arguments, found {}",
            transform.min_args,
            transform.max_args,
            args.len()
        ));
    }

    match args[0].as_ref() {
        Expression::String(interval) if INTERVALS.contains(&interval.as_str()) => {}
        _ => {
            return Err(format!(
                "the first argument of `{name}` must be one of {}",
                INTERVALS.join(", ")
            ));
        }
    }

    for arg in &args[1..] {
        match arg.as_ref() {
            Expression::Number(n) if *n >= 0.0 && n.fract() == 0.0 => {}
            _ => {
                return Err(format!(
                    "the numeric arguments of `{name}` must be non-negative integer literals"
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_accepts_every_transform() {
        for query in [
            "'app_opened'|eventSum('Days', 28, 0)",
            "'app_opened'|eventCountNonZero('Days', 28)",
            "\"app_opened\"|eventAveragePerNonZeroInterval('Weeks', 4)",
            "'app_opened'|eventAveragePerNonZeroInterval('Hours', 24, 0)",
            "'app_opened'|eventLastSeen('Days', 1)",
        ] {
            assert_eq!(validate(query), Ok(()), "{query}");
        }
    }

    #[test]
    fn test_rejects_bad_syntax() {
        assert!(validate("'app_opened'|eventSum('Days', 28,").is_err());
        assert!(validate("").is_err());
    }

    #[test]
    fn test_rejects_non_transforms() {
        assert!(validate("yolo").is_err());
        assert!(validate("true").is_err());
        assert!(validate("'a'|eventSum('Days', 1, 0) > 2").is_err());
    }

    #[test]
    fn test_rejects_unknown_transform() {
        assert!(validate("'a'|eventAveragePerInterval('Days', 1, 0)").is_err());
        let err = validate("'a'|eventAverage('Days', 1, 0)").unwrap_err();
        assert!(
            err.contains("unknown event transform `eventAverage`"),
            "{err}"
        );
    }

    #[test]
    fn test_rejects_bad_subject() {
        assert!(validate("app_opened|eventSum('Days', 1, 0)").is_err());
        assert!(validate("''|eventSum('Days', 1, 0)").is_err());
    }

    #[test]
    fn test_rejects_bad_arguments() {
        assert!(validate("'a'|eventSum('Days')").is_err());
        assert!(validate("'a'|eventSum('Days', 1, 0, 0)").is_err());
        assert!(validate("'a'|eventLastSeen('Days')").is_err());
        assert!(validate("'a'|eventLastSeen('Days', 1, 0)").is_err());
        assert!(validate("'a'|eventSum('Fortnights', 1, 0)").is_err());
        assert!(validate("'a'|eventSum('Days', -1, 0)").is_err());
        assert!(validate("'a'|eventSum('Days', 1.5, 0)").is_err());
        assert!(validate("'a'|eventSum('Days', n, 0)").is_err());
    }
}
