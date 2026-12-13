// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 TestRelic AI and RelicStratum contributors

//! Lenient field deserializers.
//!
//! YAML and JSON give typed scalars, while TXT gives only strings. These helpers
//! accept both, so all three formats load into the same model.

use std::collections::BTreeMap;
use std::str::FromStr;

use serde::de::{DeserializeOwned, Error};
use serde::{Deserialize, Deserializer};
use serde_json::Value;

fn scalar_to_string(v: Value) -> Option<String> {
    match v {
        Value::String(s) => Some(s),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    }
}

pub fn string<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let v = Value::deserialize(d)?;
    scalar_to_string(v).ok_or_else(|| D::Error::custom("expected a string"))
}

pub fn opt_string<'de, D: Deserializer<'de>>(d: D) -> Result<Option<String>, D::Error> {
    match Value::deserialize(d)? {
        Value::Null => Ok(None),
        v => scalar_to_string(v)
            .map(Some)
            .ok_or_else(|| D::Error::custom("expected a string")),
    }
}

fn parse_num<T, E>(v: Value) -> Result<T, E>
where
    T: FromStr + DeserializeOwned,
    E: Error,
{
    match v {
        Value::String(s) => s
            .trim()
            .parse::<T>()
            .map_err(|_| E::custom(format!("expected a number, found `{s}`"))),
        other => serde_json::from_value::<T>(other)
            .map_err(|e| E::custom(format!("expected a number ({e})"))),
    }
}

pub fn num<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: FromStr + DeserializeOwned,
{
    parse_num(Value::deserialize(d)?)
}

pub fn opt_num<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: Deserializer<'de>,
    T: FromStr + DeserializeOwned,
{
    match Value::deserialize(d)? {
        Value::Null => Ok(None),
        v => parse_num(v).map(Some),
    }
}

pub fn boolean<'de, D: Deserializer<'de>>(d: D) -> Result<bool, D::Error> {
    match Value::deserialize(d)? {
        Value::Bool(b) => Ok(b),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "yes" | "on" | "1" => Ok(true),
            "false" | "no" | "off" | "0" => Ok(false),
            _ => Err(D::Error::custom(format!(
                "expected true or false, found `{s}`"
            ))),
        },
        Value::Number(n) if n.as_u64() == Some(1) => Ok(true),
        Value::Number(n) if n.as_u64() == Some(0) => Ok(false),
        _ => Err(D::Error::custom("expected true or false")),
    }
}

fn to_list(v: Value) -> Result<Vec<String>, String> {
    match v {
        Value::Null => Ok(Vec::new()),
        Value::Array(items) => items
            .into_iter()
            .map(|i| scalar_to_string(i).ok_or_else(|| "expected a list of strings".to_string()))
            .collect(),
        Value::String(s) => Ok(s
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(String::from)
            .collect()),
        other => scalar_to_string(other)
            .map(|s| vec![s])
            .ok_or_else(|| "expected a list".to_string()),
    }
}

/// A list, written as a sequence or as one comma-separated string.
pub fn string_list<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<String>, D::Error> {
    to_list(Value::deserialize(d)?).map_err(D::Error::custom)
}

/// Like [`string_list`], but `None` when the key is absent or empty.
pub fn opt_string_list<'de, D: Deserializer<'de>>(d: D) -> Result<Option<Vec<String>>, D::Error> {
    let list = to_list(Value::deserialize(d)?).map_err(D::Error::custom)?;
    Ok(if list.is_empty() { None } else { Some(list) })
}

/// A list of enum values, written as a sequence or a comma-separated string.
pub fn opt_enum_list<'de, D, T>(d: D) -> Result<Option<Vec<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: DeserializeOwned,
{
    let list = to_list(Value::deserialize(d)?).map_err(D::Error::custom)?;
    if list.is_empty() {
        return Ok(None);
    }
    list.into_iter()
        .map(|s| {
            serde_json::from_value::<T>(Value::String(s))
                .map_err(|e| D::Error::custom(e.to_string()))
        })
        .collect::<Result<Vec<_>, _>>()
        .map(Some)
}

/// A map whose values are scalars, kept as strings.
pub fn string_map<'de, D: Deserializer<'de>>(d: D) -> Result<BTreeMap<String, String>, D::Error> {
    match Value::deserialize(d)? {
        Value::Null => Ok(BTreeMap::new()),
        Value::Object(map) => map
            .into_iter()
            .map(|(k, v)| {
                scalar_to_string(v)
                    .map(|s| (k.clone(), s))
                    .ok_or_else(|| D::Error::custom(format!("`{k}` must be a string")))
            })
            .collect(),
        _ => Err(D::Error::custom("expected a map of names to values")),
    }
}
