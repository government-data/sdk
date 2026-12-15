//! A DynamoDB table of string items (decision 0035: the installations'
//! enrolment records): `GetItem` read consistently, `PutItem` with a
//! condition, `DeleteItem` and `Scan`. JSON 1.0 protocol; every attribute is
//! a string (`S`), the key is the attribute `pk`.

use std::collections::BTreeMap;
use std::rc::Rc;

use serde_json::{json, Map, Value};

use crate::client::{check, Account, AwsError};
use crate::http::Request;

/// An item: attribute name to its text. The key is [`KEY`].
pub type Item = BTreeMap<String, String>;

/// The table's partition key attribute.
pub const KEY: &str = "pk";

/// A condition on the item a put replaces, in DynamoDB's expression
/// language: `#name` placeholders for attribute names, `:value` for values.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Condition {
    pub expression: String,
    pub names: BTreeMap<String, String>,
    pub values: BTreeMap<String, String>,
}

impl Condition {
    /// The item must not exist yet.
    pub fn absent() -> Self {
        Self {
            expression: format!("attribute_not_exists({KEY})"),
            ..Self::default()
        }
    }

    /// Every attribute `name` must hold `value`.
    pub fn equals(pairs: &[(&str, &str)]) -> Self {
        let mut c = Self::default();
        let mut terms = Vec::new();
        for (i, (name, value)) in pairs.iter().enumerate() {
            c.names.insert(format!("#a{i}"), (*name).to_string());
            c.values.insert(format!(":v{i}"), (*value).to_string());
            terms.push(format!("#a{i} = :v{i}"));
        }
        c.expression = terms.join(" AND ");
        c
    }
}

/// Whether a conditional write was made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    Done,
    /// The condition did not hold: nothing was written.
    ConditionFailed,
}

/// One table in the account's region.
#[derive(Debug, Clone)]
pub struct Table {
    account: Rc<Account>,
    name: String,
}

impl Table {
    pub fn new(account: Rc<Account>, name: &str) -> Self {
        Self {
            account,
            name: name.into(),
        }
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    /// `GetItem` with a consistent read: the item, or `None`.
    pub fn get(&self, key: &str) -> Result<Option<Item>, AwsError> {
        let body = json!({
            "TableName": self.name,
            "Key": { KEY: { "S": key } },
            "ConsistentRead": true,
        });
        let answer = self.call("GetItem", &body, &format!("get {key}"))?;
        answer.get("Item").map(item_from).transpose()
    }

    /// `PutItem`: the whole item written, when `condition` holds.
    pub fn put(&self, item: &Item, condition: Option<&Condition>) -> Result<Written, AwsError> {
        let key = item
            .get(KEY)
            .ok_or_else(|| AwsError::Failed(format!("an item without its {KEY}")))?;
        let mut body = json!({ "TableName": self.name, "Item": item_to(item) });
        if let Some(c) = condition {
            add_condition(&mut body, c);
        }
        match self.call("PutItem", &body, &format!("put {key}")) {
            Ok(_) => Ok(Written::Done),
            Err(AwsError::Failed(m)) if m.contains("ConditionalCheckFailed") => {
                Ok(Written::ConditionFailed)
            }
            Err(e) => Err(e),
        }
    }

    /// `DeleteItem`, when `condition` holds (none: always).
    pub fn delete(&self, key: &str, condition: Option<&Condition>) -> Result<Written, AwsError> {
        let mut body = json!({ "TableName": self.name, "Key": { KEY: { "S": key } } });
        if let Some(c) = condition {
            add_condition(&mut body, c);
        }
        match self.call("DeleteItem", &body, &format!("delete {key}")) {
            Ok(_) => Ok(Written::Done),
            Err(AwsError::Failed(m)) if m.contains("ConditionalCheckFailed") => {
                Ok(Written::ConditionFailed)
            }
            Err(e) => Err(e),
        }
    }

    /// `Scan`, every page: the items whose key starts with `prefix`.
    pub fn scan(&self, prefix: &str) -> Result<Vec<Item>, AwsError> {
        let mut items = Vec::new();
        let mut start: Option<Value> = None;
        loop {
            let mut body = json!({
                "TableName": self.name,
                "ConsistentRead": true,
                "FilterExpression": "begins_with(#k, :p)",
                "ExpressionAttributeNames": { "#k": KEY },
                "ExpressionAttributeValues": { ":p": { "S": prefix } },
            });
            if let Some(s) = start.take() {
                body["ExclusiveStartKey"] = s;
            }
            let answer = self.call("Scan", &body, "scan")?;
            for item in answer
                .get("Items")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
            {
                items.push(item_from(item)?);
            }
            match answer.get("LastEvaluatedKey") {
                Some(k) if !k.is_null() => start = Some(k.clone()),
                _ => return Ok(items),
            }
        }
    }

    fn call(&self, action: &str, body: &Value, what: &str) -> Result<Value, AwsError> {
        let what = format!("DynamoDB {action} {} ({what})", self.name);
        let url = format!("{}/", self.account.service_url("dynamodb"));
        let mut request = Request::new("POST", &url);
        request.headers.extend([
            ("content-type".into(), "application/x-amz-json-1.0".into()),
            ("x-amz-target".into(), format!("DynamoDB_20120810.{action}")),
        ]);
        request.body = body.to_string().into_bytes();
        let r = self.account.send_unchecked("dynamodb", request, &what)?;
        if !(200..300).contains(&r.status) {
            // JSON errors name their kind in `__type` (…#ConditionalCheckFailedException).
            let kind = serde_json::from_slice::<Value>(&r.body)
                .ok()
                .and_then(|v| v.get("__type").and_then(Value::as_str).map(str::to_string))
                .unwrap_or_default();
            let kind = kind.rsplit('#').next().unwrap_or_default().to_string();
            let m = format!("{what}: {} {kind}", r.status);
            return Err(match r.status {
                _ if kind.contains("AccessDenied") || r.status == 403 => AwsError::Denied(m),
                _ if kind.contains("Throttl") || kind.contains("ProvisionedThroughput") => {
                    AwsError::Unavailable(m)
                }
                429 | 500..=599 => AwsError::Unavailable(m),
                _ => AwsError::Failed(m),
            });
        }
        let r = check(&what, r)?;
        if r.body.is_empty() {
            return Ok(Value::Object(Map::new()));
        }
        serde_json::from_slice(&r.body)
            .map_err(|_| AwsError::Failed(format!("{what}: not its answer")))
    }
}

fn add_condition(body: &mut Value, c: &Condition) {
    body["ConditionExpression"] = Value::String(c.expression.clone());
    if !c.names.is_empty() {
        body["ExpressionAttributeNames"] = json!(c.names);
    }
    if !c.values.is_empty() {
        let values: Map<String, Value> = c
            .values
            .iter()
            .map(|(k, v)| (k.clone(), json!({ "S": v })))
            .collect();
        body["ExpressionAttributeValues"] = Value::Object(values);
    }
}

fn item_to(item: &Item) -> Value {
    Value::Object(
        item.iter()
            .map(|(k, v)| (k.clone(), json!({ "S": v })))
            .collect(),
    )
}

fn item_from(value: &Value) -> Result<Item, AwsError> {
    let object = value
        .as_object()
        .ok_or_else(|| AwsError::Failed("DynamoDB: an item that is not an object".into()))?;
    object
        .iter()
        .map(|(k, v)| {
            v.get("S")
                .and_then(Value::as_str)
                .map(|s| (k.clone(), s.to_string()))
                .ok_or_else(|| AwsError::Failed(format!("DynamoDB: attribute {k} is not a string")))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::{account, FakeAws};

    fn table(aws: &FakeAws) -> Table {
        Table::new(account(aws), "enrol")
    }

    #[test]
    fn a_get_reads_consistently_and_returns_the_strings() {
        let aws = FakeAws::default();
        aws.answer(
            "POST https://dynamodb.us-east-1.amazonaws.com/",
            200,
            br#"{"Item":{"pk":{"S":"i#1"},"status":{"S":"pending"}}}"#,
        );
        let item = table(&aws).get("i#1").unwrap().unwrap();
        assert_eq!(item["status"], "pending");
        let sent = aws.sent.borrow();
        assert_eq!(
            sent[0].header("x-amz-target"),
            Some("DynamoDB_20120810.GetItem")
        );
        assert!(sent[0]
            .header("authorization")
            .unwrap()
            .contains("/us-east-1/dynamodb/aws4_request"));
        let body: Value = serde_json::from_slice(&sent[0].body).unwrap();
        assert_eq!(body["ConsistentRead"], true);
        assert_eq!(body["Key"]["pk"]["S"], "i#1");
    }

    #[test]
    fn a_missing_item_is_none() {
        let aws = FakeAws::default();
        aws.answer("POST /", 200, b"{}");
        assert_eq!(table(&aws).get("i#2").unwrap(), None);
    }

    #[test]
    fn a_failed_condition_is_said_and_the_condition_sent() {
        let aws = FakeAws::default();
        aws.answer(
            "POST /",
            400,
            br#"{"__type":"com.amazonaws.dynamodb.v20120810#ConditionalCheckFailedException","message":"no"}"#,
        );
        let item: Item = [("pk".to_string(), "i#1".to_string())].into();
        let c = Condition::equals(&[("status", "pending"), ("token_sha256", "ab")]);
        assert_eq!(
            table(&aws).put(&item, Some(&c)).unwrap(),
            Written::ConditionFailed
        );
        let body: Value = serde_json::from_slice(&aws.sent.borrow()[0].body).unwrap();
        assert_eq!(body["ConditionExpression"], "#a0 = :v0 AND #a1 = :v1");
        assert_eq!(body["ExpressionAttributeNames"]["#a1"], "token_sha256");
        assert_eq!(body["ExpressionAttributeValues"][":v0"]["S"], "pending");
    }

    #[test]
    fn throttling_is_unavailable_and_a_denial_denied() {
        let aws = FakeAws::default();
        aws.answer("POST /", 400, br#"{"__type":"x#ThrottlingException"}"#);
        assert!(matches!(
            table(&aws).get("k"),
            Err(AwsError::Unavailable(_))
        ));
        let aws = FakeAws::default();
        aws.answer("POST /", 400, br#"{"__type":"x#AccessDeniedException"}"#);
        assert!(matches!(table(&aws).get("k"), Err(AwsError::Denied(_))));
    }

    #[test]
    fn a_scan_follows_the_pages() {
        let aws = FakeAws::default();
        aws.answer(
            "POST /",
            200,
            br#"{"Items":[{"pk":{"S":"i#1"}}],"LastEvaluatedKey":null}"#,
        );
        let items = table(&aws).scan("i#").unwrap();
        assert_eq!(items.len(), 1);
        let body: Value = serde_json::from_slice(&aws.sent.borrow()[0].body).unwrap();
        assert_eq!(body["ExpressionAttributeValues"][":p"]["S"], "i#");
    }
}
