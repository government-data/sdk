//! The agent's end of the config kit's link (`gd-config seed --agent`,
//! the kit's `seed/agent_link.py`): one JSON object per line. The kit
//! writes its platform calls and its questions on its standard output; the
//! agent makes each call itself, with its certificate, on the quality
//! module's seed routes, and answers on the kit's standard input, in
//! order. Only the seed's calls are made ([`allowed`]; quality refuses any
//! other too). Neither the calls' bodies nor the answers are logged or
//! shown: a source's body carries the reader's password.

use std::io::{BufRead, Write};

use serde_json::{json, Value};

/// Where the seed's calls are made: the catalog's module, its seed routes.
pub trait SeedCalls {
    /// `method` on `path` (`/quality/sources…`) with `query`; the status
    /// and the JSON answer, whatever the status.
    fn call(
        &self,
        method: &str,
        path: &str,
        query: &[(String, String)],
        body: Option<&Value>,
    ) -> Result<(u16, Value), String>;
}

/// A source's name as quality takes it.
fn source_name(name: &str) -> bool {
    let mut chars = name.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && name.len() <= 63
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
}

/// Whether `method` on `path` is one of the seed's calls.
pub fn allowed(method: &str, path: &str) -> bool {
    let parts: Vec<&str> = path.split('/').collect();
    match parts.as_slice() {
        ["", "quality", "sources"] => method == "GET",
        ["", "quality", "sources", name] => method == "PUT" && source_name(name),
        ["", "quality", "sources", name, "seed"] => {
            matches!(method, "GET" | "POST") && source_name(name)
        }
        ["", "quality", "sources", name, "tables"] => method == "POST" && source_name(name),
        _ => false,
    }
}

/// What the link did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Served {
    pub calls: usize,
    pub refused: usize,
}

/// One answer line.
fn send(to_kit: &mut dyn Write, answer: &Value) -> Result<(), String> {
    let mut line = answer.to_string();
    line.push('\n');
    to_kit
        .write_all(line.as_bytes())
        .and_then(|()| to_kit.flush())
        .map_err(|e| format!("the config kit's input: {e}"))
}

/// Serves the kit's lines until it closes its output: each call made
/// through `calls`, each question asked with `ask`.
pub fn serve(
    from_kit: &mut dyn BufRead,
    to_kit: &mut dyn Write,
    calls: &dyn SeedCalls,
    ask: &mut dyn FnMut(&str) -> bool,
) -> Result<Served, String> {
    let mut served = Served::default();
    let mut line = String::new();
    loop {
        line.clear();
        let n = from_kit
            .read_line(&mut line)
            .map_err(|e| format!("the config kit's output: {e}"))?;
        if n == 0 {
            return Ok(served);
        }
        let Ok(msg) = serde_json::from_str::<Value>(line.trim()) else {
            return Err("the config kit wrote a line that is not its link's".into());
        };
        if let Some(question) = msg["ask"].as_str() {
            let answer = ask(question);
            send(to_kit, &json!({ "answer": answer }))?;
            continue;
        }
        let id = msg["call"].clone();
        let (Some(method), Some(path)) = (msg["method"].as_str(), msg["path"].as_str()) else {
            return Err("the config kit wrote a call without its method or path".into());
        };
        if !allowed(method, path) {
            served.refused += 1;
            let error = format!("{method} {path} is not one of the seed's calls: refused");
            send(to_kit, &json!({ "call": id, "error": error }))?;
            continue;
        }
        let query: Vec<(String, String)> = msg["query"]
            .as_object()
            .map(|q| {
                q.iter()
                    .map(|(k, v)| (k.clone(), v.as_str().unwrap_or_default().to_string()))
                    .collect()
            })
            .unwrap_or_default();
        let body = msg.get("body").filter(|b| !b.is_null());
        served.calls += 1;
        let answer = match calls.call(method, path, &query, body) {
            // A quality that predates the agent's seed calls has no route.
            Ok((404, Value::Null)) => json!({ "call": id, "error":
                "the quality module answers no seed calls for the agent: it predates them \
                 (platform 1.4.2); update the platform first" }),
            Ok((status, body)) => json!({ "call": id, "status": status, "body": body }),
            Err(e) => json!({ "call": id, "error": e }),
        };
        send(to_kit, &answer)?;
    }
}

/// `path?query`, the query's values percent-encoded.
pub fn with_query(path: &str, query: &[(String, String)]) -> String {
    if query.is_empty() {
        return path.to_string();
    }
    let enc = |s: &str| {
        s.bytes()
            .map(|b| match b {
                b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                    (b as char).to_string()
                }
                _ => format!("%{b:02X}"),
            })
            .collect::<String>()
    };
    let q: Vec<String> = query
        .iter()
        .map(|(k, v)| format!("{}={}", enc(k), enc(v)))
        .collect();
    format!("{path}?{}", q.join("&"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[derive(Default)]
    struct Fake {
        made: RefCell<Vec<String>>,
    }

    impl SeedCalls for Fake {
        fn call(
            &self,
            method: &str,
            path: &str,
            query: &[(String, String)],
            body: Option<&Value>,
        ) -> Result<(u16, Value), String> {
            self.made.borrow_mut().push(format!(
                "{method} {} {}",
                with_query(path, query),
                body.map_or(String::new(), |b| b["event"].to_string())
            ));
            match path {
                "/quality/sources" => Ok((200, json!([]))),
                "/quality/sources/gone/seed" => Ok((404, Value::Null)),
                "/quality/sources/down/seed" => Err("quality does not answer".into()),
                _ => Ok((201, json!({}))),
            }
        }
    }

    fn run(lines: &[Value], answers: &mut Vec<bool>) -> (Served, Vec<Value>, Fake) {
        let input: String = lines.iter().map(|l| format!("{l}\n")).collect();
        let mut out = Vec::new();
        let fake = Fake::default();
        let mut ask = |_: &str| answers.remove(0);
        let served = serve(&mut input.as_bytes(), &mut out, &fake, &mut ask).unwrap();
        let answers = String::from_utf8(out)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        (served, answers, fake)
    }

    #[test]
    fn the_seed_s_calls_are_made_and_answered_in_order() {
        let (served, answers, fake) = run(
            &[
                json!({"call": 1, "method": "GET", "path": "/quality/sources"}),
                json!({"ask": "point it?"}),
                json!({"call": 2, "method": "POST", "path": "/quality/sources/sqlserver/seed",
                       "body": {"event": "applied"}}),
                json!({"call": 3, "method": "POST", "path": "/quality/sources/sqlserver/tables",
                       "query": {"database": "Otra DB"}}),
            ],
            &mut vec![true],
        );
        assert_eq!(
            served,
            Served {
                calls: 3,
                refused: 0
            }
        );
        assert_eq!(answers[0], json!({"call": 1, "status": 200, "body": []}));
        assert_eq!(answers[1], json!({"answer": true}));
        assert_eq!(answers[2]["status"], 201);
        assert_eq!(
            *fake.made.borrow(),
            [
                "GET /quality/sources ",
                "POST /quality/sources/sqlserver/seed \"applied\"",
                "POST /quality/sources/sqlserver/tables?database=Otra%20DB ",
            ]
        );
    }

    #[test]
    fn any_other_call_is_refused_without_being_made() {
        let (served, answers, fake) = run(
            &[
                json!({"call": 1, "method": "DELETE", "path": "/quality/sources/sqlserver"}),
                json!({"call": 2, "method": "GET", "path": "/quality/datasets"}),
                json!({"call": 3, "method": "PUT", "path": "/quality/sources/../x"}),
                json!({"call": 4, "method": "GET", "path": "/v1/accounts"}),
            ],
            &mut vec![],
        );
        assert_eq!(
            served,
            Served {
                calls: 0,
                refused: 4
            }
        );
        assert!(answers
            .iter()
            .all(|a| a["error"].as_str().unwrap().ends_with("refused")));
        assert!(fake.made.borrow().is_empty());
    }

    #[test]
    fn an_old_quality_and_a_failed_call_are_said_to_the_kit() {
        let (_, answers, _) = run(
            &[
                json!({"call": 1, "method": "GET", "path": "/quality/sources/gone/seed"}),
                json!({"call": 2, "method": "GET", "path": "/quality/sources/down/seed"}),
            ],
            &mut vec![],
        );
        assert!(answers[0]["error"]
            .as_str()
            .unwrap()
            .contains("platform 1.4.2"));
        assert_eq!(answers[1]["error"], "quality does not answer");
    }

    #[test]
    fn a_line_that_is_not_the_link_s_stops() {
        let mut out = Vec::new();
        let mut ask = |_: &str| false;
        let err = serve(
            &mut "hello\n".as_bytes(),
            &mut out,
            &Fake::default(),
            &mut ask,
        )
        .unwrap_err();
        assert!(err.contains("not its link's"));
    }

    #[test]
    fn source_names_are_quality_s() {
        assert!(allowed("PUT", "/quality/sources/sqlserver_2"));
        assert!(!allowed("PUT", "/quality/sources/SQL"));
        assert!(!allowed("PUT", "/quality/sources/"));
        assert!(!allowed("GET", "/quality/sources/a/seed/x"));
    }
}
