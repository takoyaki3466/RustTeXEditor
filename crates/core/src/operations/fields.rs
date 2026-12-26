//! 操作の項目を、型を確かめながら1つずつ取り出す。

use serde_json::{Map, Value};

use crate::gate::Fault;

/// 操作1つの項目。使わなかった項目が残れば、綴りの間違いとして断る。
pub struct Fields<'a> {
    map: &'a Map<String, Value>,
    used: Vec<&'static str>,
}

fn wrong(key: &str, kind: &str) -> Fault {
    Fault::new("field", format!("{key} は{kind}"))
}

impl<'a> Fields<'a> {
    pub fn new(value: &'a Value) -> Result<Self, Fault> {
        let map = value.as_object().ok_or_else(|| Fault::new("field", "操作は {…} で書く"))?;
        Ok(Self { map, used: Vec::new() })
    }

    /// そのままの値。`null` は、ないものとみなす。
    pub fn value(&mut self, key: &'static str) -> Option<&'a Value> {
        self.used.push(key);
        self.map.get(key).filter(|value| !value.is_null())
    }

    pub fn has(&self, key: &str) -> bool {
        self.map.get(key).is_some_and(|value| !value.is_null())
    }

    pub fn text(&mut self, key: &'static str) -> Result<Option<String>, Fault> {
        match self.value(key) {
            None => Ok(None),
            Some(Value::String(text)) => Ok(Some(text.clone())),
            Some(Value::Number(number)) => Ok(Some(number.to_string())),
            Some(_) => Err(wrong(key, "文字で書く")),
        }
    }

    pub fn need(&mut self, key: &'static str) -> Result<String, Fault> {
        self.text(key)?.ok_or_else(|| Fault::new("field", format!("{key} がない")))
    }

    pub fn number(&mut self, key: &'static str) -> Result<Option<f32>, Fault> {
        match self.value(key) {
            None => Ok(None),
            Some(value) => match value.as_f64().filter(|n| n.is_finite()) {
                Some(number) => Ok(Some(number as f32)),
                None => Err(wrong(key, "数で書く")),
            },
        }
    }

    pub fn flag(&mut self, key: &'static str) -> Result<Option<bool>, Fault> {
        match self.value(key) {
            None => Ok(None),
            Some(Value::Bool(on)) => Ok(Some(*on)),
            Some(_) => Err(wrong(key, " true か false")),
        }
    }

    pub fn array(&mut self, key: &'static str) -> Result<Option<&'a Vec<Value>>, Fault> {
        match self.value(key) {
            None => Ok(None),
            Some(Value::Array(all)) => Ok(Some(all)),
            Some(_) => Err(wrong(key, "並び […] で書く")),
        }
    }

    pub fn object(&mut self, key: &'static str) -> Result<Option<&'a Map<String, Value>>, Fault> {
        match self.value(key) {
            None => Ok(None),
            Some(Value::Object(map)) => Ok(Some(map)),
            Some(_) => Err(wrong(key, " {…} で書く")),
        }
    }

    /// 決まった言葉のどれか。
    pub fn choice(
        &mut self,
        key: &'static str,
        known: &[&'static str],
    ) -> Result<Option<&'static str>, Fault> {
        let Some(text) = self.text(key)? else { return Ok(None) };
        let found = known.iter().find(|name| **name == text).copied();
        found.map(Some).ok_or_else(|| wrong(key, &format!(" {} のどれか", known.join("・"))))
    }

    /// 項目をすべて読み終えた。知らない項目があれば断る。
    pub fn finish(&self) -> Result<(), Fault> {
        let common = ["op", "as", "id", "at", "rev", "if"];
        let known =
            |key: &str| self.used.contains(&key) || common.contains(&key) && !self.stray(key);
        match self.map.keys().find(|key| !known(key)) {
            Some(key) => Err(Fault::new("field", format!("{key} は知らない項目"))),
            None => Ok(()),
        }
    }

    /// 使わない場所の指定。
    fn stray(&self, key: &str) -> bool {
        matches!(key, "id" | "at") && !self.used.contains(&key)
    }
}
