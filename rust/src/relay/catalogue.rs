// SPDX-License-Identifier: AGPL-3.0-only

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;

use data_encoding::{BASE32_NOPAD, HEXLOWER};
use hmac::{Hmac, KeyInit, Mac};
use rusqlite::{Connection, OptionalExtension, Row, Transaction, params};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use thiserror::Error;
use uuid::Uuid;

use super::policy::{
    ControlPorts, DEFAULT_CONTROL_PORTS, InvalidResource, Resource, network_text, parse_resource,
};

pub const MAX_RESOURCES: usize = 16;
pub const MAX_CATALOGUE_BYTES: usize = 12 * 1024;
const MAX_GENERATION: i64 = 9_007_199_254_740_991;
const PUBLIC_FIELDS: [&str; 13] = [
    "id",
    "label",
    "scheme",
    "host",
    "port",
    "start",
    "paths",
    "methods",
    "allow_loopback",
    "networks",
    "tls_pinned",
    "definition_digest",
    "digest",
];

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResourceAnnouncement {
    pub id: String,
    pub label: String,
    pub scheme: String,
    pub host: String,
    pub port: u16,
    pub start: String,
    pub paths: Vec<String>,
    pub methods: Vec<String>,
    pub allow_loopback: bool,
    pub networks: Vec<String>,
    pub tls_pinned: bool,
    pub definition_digest: String,
    pub digest: String,
}

impl fmt::Debug for ResourceAnnouncement {
    fn fmt(&self, output: &mut fmt::Formatter<'_>) -> fmt::Result {
        output
            .debug_struct("ResourceAnnouncement")
            .finish_non_exhaustive()
    }
}

impl ResourceAnnouncement {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn digest(&self) -> &str {
        &self.digest
    }

    pub fn to_wire(&self) -> Value {
        json!(self)
    }

    /// Reconstruct the public request policy for the HTTP facade. The provider
    /// checks its own executable definition, including the private TLS pin.
    pub fn request_policy(&self, ports: &ControlPorts) -> Result<Resource, InvalidResource> {
        if self.tls_pinned && self.scheme != "https" {
            return Err(InvalidResource::new("tls_fingerprint"));
        }
        public_request_policy(&self.to_wire(), ports, "")
    }
}

fn serialized(value: &Value) -> Result<Vec<u8>, InvalidResource> {
    let mut sorted = value.clone();
    sorted.sort_all_objects();
    serde_json::to_vec(&sorted).map_err(|_| InvalidResource::new("fields"))
}

fn sha256(value: &Value) -> Result<String, InvalidResource> {
    Ok(HEXLOWER.encode(&Sha256::digest(serialized(value)?)))
}

fn control_ports(ports: &ControlPorts) -> ControlPorts {
    let mut result = ports.clone();
    result.extend(DEFAULT_CONTROL_PORTS);
    result
}

fn parse_port(value: &Value) -> Result<u16, InvalidResource> {
    value
        .as_u64()
        .and_then(|port| u16::try_from(port).ok())
        .filter(|port| *port > 0)
        .ok_or(InvalidResource::new("url"))
}

fn url(scheme: &str, host: &str, port: u16, start: &str) -> String {
    let authority = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    // Keep the original URL budget when a declaration omitted its default port.
    if matches!((scheme, port), ("http", 80) | ("https", 443)) {
        format!("{scheme}://{authority}{start}")
    } else {
        format!("{scheme}://{authority}:{port}{start}")
    }
}

fn projection(resource: &Resource) -> Map<String, Value> {
    let paths = resource.paths().iter().collect::<BTreeSet<_>>();
    let networks = resource
        .networks()
        .iter()
        .map(network_text)
        .collect::<BTreeSet<_>>();
    Map::from_iter([
        ("id".to_owned(), json!(resource.id())),
        ("label".to_owned(), json!(resource.label())),
        ("scheme".to_owned(), json!(resource.scheme())),
        ("host".to_owned(), json!(resource.host())),
        ("port".to_owned(), json!(resource.port())),
        ("start".to_owned(), json!(resource.start())),
        ("paths".to_owned(), json!(paths)),
        ("methods".to_owned(), json!(resource.methods())),
        (
            "allow_loopback".to_owned(),
            json!(resource.allow_loopback()),
        ),
        ("networks".to_owned(), json!(networks)),
    ])
}

fn definition(
    resource: &Resource,
    ports: &ControlPorts,
) -> Result<Map<String, Value>, InvalidResource> {
    let checked = parse_resource(
        &json!({
            "id": resource.id(),
            "label": resource.label(),
            "url": url(resource.scheme(), resource.host(), resource.port(), resource.start()),
            "paths": resource.paths(),
            "methods": resource.methods(),
            "allow_loopback": resource.allow_loopback(),
            "networks": resource.networks().iter().map(network_text).collect::<Vec<_>>(),
            "tls_fingerprint": resource.tls_fingerprint(),
        }),
        &control_ports(ports),
    )?;
    if checked.label() != resource.label() {
        return Err(InvalidResource::new("label"));
    }
    let mut definition = projection(&checked);
    definition.insert(
        "tls_fingerprint".to_owned(),
        json!(checked.tls_fingerprint()),
    );
    Ok(definition)
}

/// Hash the canonical normalized definition, including the provider's private certificate pin.
pub fn definition_digest(
    resource: &Resource,
    ports: &ControlPorts,
) -> Result<String, InvalidResource> {
    sha256(&Value::Object(definition(resource, ports)?))
}

pub fn announce_resource(
    resource: &Resource,
    ports: &ControlPorts,
) -> Result<Value, InvalidResource> {
    let mut definition = definition(resource, ports)?;
    let commitment = sha256(&Value::Object(definition.clone()))?;
    definition.remove("tls_fingerprint");
    definition.insert(
        "tls_pinned".to_owned(),
        json!(!resource.tls_fingerprint().is_empty()),
    );
    definition.insert("definition_digest".to_owned(), json!(commitment));
    let public_digest = sha256(&Value::Object(definition.clone()))?;
    definition.insert("digest".to_owned(), json!(public_digest));
    Ok(Value::Object(definition))
}

fn valid_digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn public_projection(
    entry: &Value,
    ports: &ControlPorts,
) -> Result<Map<String, Value>, InvalidResource> {
    let object = entry.as_object().ok_or(InvalidResource::new("fields"))?;
    if object.len() != PUBLIC_FIELDS.len()
        || PUBLIC_FIELDS
            .iter()
            .any(|field| !object.contains_key(*field))
    {
        return Err(InvalidResource::new("fields"));
    }
    for field in ["definition_digest", "digest"] {
        if !entry[field].as_str().is_some_and(valid_digest) {
            return Err(InvalidResource::new(field));
        }
    }
    let tls_pinned = entry["tls_pinned"]
        .as_bool()
        .ok_or(InvalidResource::new("tls_pinned"))?;
    // Validate the pin/scheme combination with a sentinel. Only the provider knows the pin.
    let sentinel = if tls_pinned {
        "0".repeat(64)
    } else {
        String::new()
    };
    let checked = public_request_policy(entry, ports, &sentinel)?;
    let mut public = projection(&checked);
    for field in [
        "id",
        "label",
        "scheme",
        "host",
        "port",
        "start",
        "allow_loopback",
    ] {
        if public.get(field) != object.get(field) {
            return Err(InvalidResource::new(field));
        }
    }
    public.insert("tls_pinned".to_owned(), entry["tls_pinned"].clone());
    public.insert(
        "definition_digest".to_owned(),
        entry["definition_digest"].clone(),
    );
    Ok(public)
}

fn public_request_policy(
    entry: &Value,
    ports: &ControlPorts,
    pin: &str,
) -> Result<Resource, InvalidResource> {
    let url_part = |field: &str| entry[field].as_str().ok_or(InvalidResource::new("url"));
    parse_resource(
        &json!({
            "id": entry["id"],
            "label": entry["label"],
            "url": url(url_part("scheme")?, url_part("host")?, parse_port(&entry["port"])?, url_part("start")?),
            "paths": entry["paths"],
            "methods": entry["methods"],
            "allow_loopback": entry["allow_loopback"],
            "networks": entry["networks"],
            "tls_fingerprint": pin,
        }),
        &control_ports(ports),
    )
}

pub fn announcement_digest(entry: &Value, ports: &ControlPorts) -> Result<String, InvalidResource> {
    sha256(&Value::Object(public_projection(entry, ports)?))
}

pub fn parse_announcement(
    entry: &Value,
    ports: &ControlPorts,
) -> Result<ResourceAnnouncement, InvalidResource> {
    let mut public = public_projection(entry, ports)?;
    if sha256(&Value::Object(public.clone()))? != entry["digest"].as_str().unwrap_or_default() {
        return Err(InvalidResource::new("digest"));
    }
    public.insert("digest".to_owned(), entry["digest"].clone());
    serde_json::from_value(Value::Object(public)).map_err(|_| InvalidResource::new("fields"))
}

fn budget(value: &Value) -> Result<&[Value], InvalidResource> {
    let entries = value.as_array().ok_or(InvalidResource::new("resources"))?;
    if entries.len() > MAX_RESOURCES || serialized(value)?.len() > MAX_CATALOGUE_BYTES {
        return Err(InvalidResource::new("resources"));
    }
    Ok(entries)
}

pub fn parse_catalogue(
    value: &Value,
    ports: &ControlPorts,
) -> Result<Vec<ResourceAnnouncement>, InvalidResource> {
    let entries = budget(value)?
        .iter()
        .map(|entry| parse_announcement(entry, ports))
        .collect::<Result<Vec<_>, _>>()?;
    if entries
        .iter()
        .map(|entry| entry.id.as_str())
        .collect::<BTreeSet<_>>()
        .len()
        != entries.len()
    {
        return Err(InvalidResource::new("resources"));
    }
    Ok(entries)
}

pub fn announce_catalogue(
    resources: &[Resource],
    ports: &ControlPorts,
) -> Result<Value, InvalidResource> {
    if resources.len() > MAX_RESOURCES {
        return Err(InvalidResource::new("resources"));
    }
    let value = Value::Array(
        resources
            .iter()
            .map(|resource| announce_resource(resource, ports))
            .collect::<Result<Vec<_>, _>>()?,
    );
    let entries = budget(&value)?;
    if entries
        .iter()
        .map(|entry| entry["id"].as_str())
        .collect::<BTreeSet<_>>()
        .len()
        != entries.len()
    {
        return Err(InvalidResource::new("resources"));
    }
    Ok(value)
}

#[derive(Clone, Copy, Debug, Eq, Error, PartialEq)]
#[error("{code}")]
pub struct CatalogueError {
    pub code: &'static str,
    pub status: u16,
}

impl CatalogueError {
    const fn new(code: &'static str, status: u16) -> Self {
        Self { code, status }
    }
}

impl From<rusqlite::Error> for CatalogueError {
    fn from(_: rusqlite::Error) -> Self {
        Self::new("relay_storage_unavailable", 503)
    }
}

/// A durable resource record. Its definition is public only inside its workspace.
#[derive(Clone)]
pub struct ResourceRecord {
    pub id: String,
    pub workspace_id: String,
    pub owner_id: String,
    pub resource_id: String,
    pub definition: Value,
    pub announced_digest: String,
    pub approved_digest: String,
    pub enabled: bool,
    pub generation: i64,
    pub host_label: String,
    pub created_at: i64,
    pub updated_at: i64,
}

fn resource_record(row: &Row<'_>) -> rusqlite::Result<ResourceRecord> {
    let definition = serde_json::from_str(&row.get::<_, String>("definition")?)
        .map_err(|_| rusqlite::Error::InvalidQuery)?;
    Ok(ResourceRecord {
        id: row.get("id")?,
        workspace_id: row.get("workspace_id")?,
        owner_id: row.get("owner_id")?,
        resource_id: row.get("resource_id")?,
        definition,
        announced_digest: row.get("announced_digest")?,
        approved_digest: row.get("approved_digest")?,
        enabled: row.get("enabled")?,
        generation: row.get("generation")?,
        host_label: row.get("host_label")?,
        created_at: row.get("created_at")?,
        updated_at: row.get("updated_at")?,
    })
}

pub fn resource(
    db: &Connection,
    workspace: &str,
    resource_key: &str,
) -> Result<ResourceRecord, CatalogueError> {
    db.query_row(
        "SELECT * FROM relay_resources WHERE id=? AND workspace_id=?",
        params![resource_key, workspace],
        resource_record,
    )
    .optional()?
    .ok_or(CatalogueError::new("relay_resource_unknown", 404))
}

pub fn resources(db: &Connection, workspace: &str) -> Result<Vec<ResourceRecord>, CatalogueError> {
    let mut query = db.prepare(
        "SELECT * FROM relay_resources WHERE workspace_id=? ORDER BY owner_id,resource_id",
    )?;
    Ok(query
        .query_map([workspace], resource_record)?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn assignments(
    db: &Connection,
    workspace: &str,
) -> Result<Vec<(String, String)>, CatalogueError> {
    let mut query = db.prepare("SELECT resource_key,screen_id FROM relay_assignments WHERE workspace_id=? ORDER BY resource_key,screen_id")?;
    Ok(query
        .query_map([workspace], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn has_resources(
    db: &Connection,
    workspace: &str,
    owner: &str,
) -> Result<bool, CatalogueError> {
    Ok(db.query_row(
        "SELECT EXISTS(SELECT 1 FROM relay_resources WHERE workspace_id=? AND owner_id=?)",
        params![workspace, owner],
        |row| row.get(0),
    )?)
}

fn next_generation(value: i64) -> Result<i64, CatalogueError> {
    if (1..MAX_GENERATION).contains(&value) {
        Ok(value + 1)
    } else {
        Err(CatalogueError::new("relay_generation_exhausted", 409))
    }
}

fn random<const N: usize>() -> Result<[u8; N], CatalogueError> {
    let mut data = [0; N];
    getrandom::fill(&mut data).map_err(|_| CatalogueError::new("relay_busy", 503))?;
    Ok(data)
}

fn serialized_announcement(entry: &ResourceAnnouncement) -> Result<String, CatalogueError> {
    let bytes = serialized(&entry.to_wire())
        .map_err(|_| CatalogueError::new("relay_storage_unavailable", 503))?;
    String::from_utf8(bytes).map_err(|_| CatalogueError::new("relay_storage_unavailable", 503))
}

fn insert(
    tx: &Transaction<'_>,
    workspace: &str,
    owner: &str,
    entry: &ResourceAnnouncement,
    approved_digest: &str,
    now: i64,
) -> Result<(), CatalogueError> {
    let ident = Uuid::new_v4().to_string();
    let definition = serialized_announcement(entry)?;
    for _ in 0..5 {
        let label = BASE32_NOPAD.encode(&random::<10>()?).to_ascii_lowercase();
        let inserted = tx.execute(
            "INSERT INTO relay_resources
             (id,workspace_id,owner_id,resource_id,definition,announced_digest,approved_digest,host_label,created_at,updated_at)
             VALUES (?,?,?,?,?,?,?,?,?,?) ON CONFLICT(host_label) DO NOTHING",
            params![ident, workspace, owner, entry.id, definition, entry.digest, approved_digest, label, now, now],
        )?;
        if inserted != 0 {
            return Ok(());
        }
    }
    Err(CatalogueError::new("relay_busy", 503))
}

fn delete_resource(
    tx: &Transaction<'_>,
    workspace: &str,
    resource_key: &str,
) -> Result<(), CatalogueError> {
    tx.execute(
        "DELETE FROM relay_assignments WHERE workspace_id=? AND resource_key=?",
        params![workspace, resource_key],
    )?;
    tx.execute(
        "DELETE FROM relay_resources WHERE workspace_id=? AND id=?",
        params![workspace, resource_key],
    )?;
    Ok(())
}

/// Persist a validated catalogue for the authenticated owner. Invalidate the returned
/// resource keys only after the caller commits its transaction.
pub fn reconcile(
    tx: &Transaction<'_>,
    workspace: &str,
    owner: &str,
    entries: &[ResourceAnnouncement],
    now: i64,
) -> Result<Vec<String>, CatalogueError> {
    let records = {
        let mut query =
            tx.prepare("SELECT * FROM relay_resources WHERE workspace_id=? AND owner_id=?")?;
        query
            .query_map(params![workspace, owner], resource_record)?
            .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let incoming: BTreeSet<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
    let mut changed = Vec::new();
    for row in records
        .iter()
        .filter(|row| !incoming.contains(row.resource_id.as_str()))
    {
        delete_resource(tx, workspace, &row.id)?;
        changed.push(row.id.clone());
    }
    let mut previous: BTreeMap<_, _> = records
        .into_iter()
        .map(|row| (row.resource_id.clone(), row))
        .collect();
    for entry in entries {
        let Some(row) = previous.remove(&entry.id) else {
            insert(tx, workspace, owner, entry, "", now)?;
            continue;
        };
        if row.announced_digest != entry.digest {
            // A browser keeps what a page stored at its address: a new definition gets a new one.
            delete_resource(tx, workspace, &row.id)?;
            insert(tx, workspace, owner, entry, &row.approved_digest, now)?;
            changed.push(row.id);
        }
    }
    Ok(changed)
}

pub fn enable(
    tx: &Transaction<'_>,
    workspace: &str,
    resource_key: &str,
    displayed_digest: &str,
    now: i64,
) -> Result<(), CatalogueError> {
    let row = resource(tx, workspace, resource_key)?;
    if row.announced_digest != displayed_digest {
        return Err(CatalogueError::new("relay_definition_changed", 409));
    }
    tx.execute(
        "UPDATE relay_resources SET approved_digest=announced_digest,enabled=1,updated_at=?
                WHERE id=? AND workspace_id=? AND announced_digest=?",
        params![now, resource_key, workspace, displayed_digest],
    )?;
    Ok(())
}

/// Advance the generation on the transition to disabled. The caller publishes the
/// invalidation after commit when the returned value is true.
pub fn disable(
    tx: &Transaction<'_>,
    workspace: &str,
    resource_key: &str,
    now: i64,
) -> Result<bool, CatalogueError> {
    let row = resource(tx, workspace, resource_key)?;
    if !row.enabled {
        return Ok(false);
    }
    tx.execute("UPDATE relay_resources SET enabled=0,generation=?,updated_at=? WHERE id=? AND workspace_id=?",
        params![next_generation(row.generation)?, now, resource_key, workspace])?;
    Ok(true)
}

struct AsciiJson;

impl serde_json::ser::Formatter for AsciiJson {
    fn write_string_fragment<W: ?Sized + io::Write>(
        &mut self,
        writer: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        for character in fragment.chars() {
            if character.is_ascii() && character != '\x7f' {
                writer.write_all(&[character as u8])?;
            } else {
                for unit in character.encode_utf16(&mut [0; 2]) {
                    write!(writer, "\\u{unit:04x}")?;
                }
            }
        }
        Ok(())
    }
}

fn assignment_mac(
    secret: &[u8; 32],
    screen: &str,
    resource: &str,
    generation: i64,
    nonce: &[u8; 32],
) -> Result<Hmac<Sha256>, CatalogueError> {
    let mut bytes = Vec::new();
    (
        "relay-v1",
        screen,
        resource,
        generation,
        HEXLOWER.encode(nonce),
    )
        .serialize(&mut serde_json::Serializer::with_formatter(
            &mut bytes, AsciiJson,
        ))
        .map_err(|_| CatalogueError::new("relay_storage_unavailable", 503))?;
    let mut mac =
        <Hmac<Sha256> as KeyInit>::new_from_slice(secret).expect("HMAC accepts a 32-byte key");
    mac.update(&bytes);
    Ok(mac)
}

pub fn assign(
    tx: &Transaction<'_>,
    secret: &[u8; 32],
    workspace: &str,
    resource_key: &str,
    screen: &str,
    now: i64,
) -> Result<String, CatalogueError> {
    let row = resource(tx, workspace, resource_key)?;
    if !row.enabled || row.approved_digest != row.announced_digest {
        return Err(CatalogueError::new("relay_resource_disabled", 409));
    }
    let remote: bool = tx.query_row("SELECT EXISTS(SELECT 1 FROM displays WHERE id=? AND workspace_id=? AND transport='remote')",
        params![screen, workspace], |row| row.get(0))?;
    if !remote {
        return Err(CatalogueError::new("relay_remote_required", 400));
    }
    let nonce = random::<32>()?;
    let tag = assignment_mac(secret, screen, resource_key, row.generation, &nonce)?
        .finalize()
        .into_bytes();
    tx.execute(
        "DELETE FROM relay_assignments WHERE workspace_id=? AND resource_key=? AND screen_id=?",
        params![workspace, resource_key, screen],
    )?;
    tx.execute(
        "INSERT INTO relay_assignments (workspace_id,screen_id,resource_key,nonce,created_at)
                VALUES (?,?,?,?,?)",
        params![workspace, screen, resource_key, &nonce[..], now],
    )?;
    Ok(format!("{screen}.{}", HEXLOWER.encode(&tag)))
}

pub fn unassign(
    tx: &Transaction<'_>,
    workspace: &str,
    resource_key: &str,
    screen: &str,
) -> Result<(), CatalogueError> {
    resource(tx, workspace, resource_key)?;
    tx.execute(
        "DELETE FROM relay_assignments WHERE workspace_id=? AND resource_key=? AND screen_id=?",
        params![workspace, resource_key, screen],
    )?;
    Ok(())
}

/// Assignment identity authenticated against SQLite. The caller must also resolve and
/// validate the current, negotiated provider link before allowing any request.
#[derive(Clone)]
pub struct RelayAccess {
    pub workspace_id: String,
    pub consumer_id: String,
    pub resource_key: String,
    pub generation: i64,
    pub nonce: [u8; 32],
}

fn access_row(
    db: &Connection,
    workspace: &str,
    resource_key: &str,
    screen: &str,
) -> Result<Option<(ResourceRecord, [u8; 32])>, CatalogueError> {
    Ok(db
        .query_row(
            "SELECT r.*,a.nonce FROM relay_resources r
         JOIN relay_assignments a ON a.resource_key=r.id AND a.workspace_id=r.workspace_id
         JOIN displays s ON s.id=a.screen_id AND s.workspace_id=a.workspace_id
         WHERE r.id=? AND r.workspace_id=? AND a.workspace_id=? AND a.screen_id=?
         AND s.workspace_id=? AND s.transport='remote'",
            params![resource_key, workspace, workspace, screen, workspace],
            |row| Ok((resource_record(row)?, row.get("nonce")?)),
        )
        .optional()?)
}

pub fn valid_host_label(label: &str) -> bool {
    label.len() == 16
        && label
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'2'..=b'7'))
}

/// The public host is the sole tenantless lookup. Follow-up queries use its workspace.
pub fn verify_assignment(
    db: &Connection,
    secret: &[u8; 32],
    host_label: &str,
    capability: &str,
) -> Result<Option<RelayAccess>, CatalogueError> {
    if !valid_host_label(host_label) || capability.chars().count() > 200 {
        return Ok(None);
    }
    let Some((screen, tag)) = capability.split_once('.') else {
        return Ok(None);
    };
    if screen.is_empty() || !valid_digest(tag) {
        return Ok(None);
    }
    let target: Option<(String, String)> = db
        .query_row(
            "SELECT id,workspace_id FROM relay_resources WHERE host_label=?",
            [host_label],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    let Some((resource_key, workspace_id)) = target else {
        return Ok(None);
    };
    let Some((row, nonce)) = access_row(db, &workspace_id, &resource_key, screen)? else {
        return Ok(None);
    };
    let tag = HEXLOWER
        .decode(tag.as_bytes())
        .map_err(|_| CatalogueError::new("relay_storage_unavailable", 503))?;
    let mac = assignment_mac(secret, screen, &row.id, row.generation, &nonce)?;
    if !row.enabled
        || row.approved_digest != row.announced_digest
        || mac.verify_slice(&tag).is_err()
    {
        return Ok(None);
    }
    Ok(Some(RelayAccess {
        workspace_id,
        consumer_id: screen.to_owned(),
        resource_key,
        generation: row.generation,
        nonce,
    }))
}

pub fn current_assignment(
    db: &Connection,
    access: &RelayAccess,
    host_label: Option<&str>,
) -> Result<Option<ResourceRecord>, CatalogueError> {
    let Some((row, nonce)) = access_row(
        db,
        &access.workspace_id,
        &access.resource_key,
        &access.consumer_id,
    )?
    else {
        return Ok(None);
    };
    Ok((row.enabled
        && row.approved_digest == row.announced_digest
        && row.generation == access.generation
        && host_label.is_none_or(|host| host == row.host_label)
        && bool::from(nonce.ct_eq(&access.nonce)))
    .then_some(row))
}

#[cfg(test)]
mod tests {
    use rusqlite::TransactionBehavior;

    use super::*;

    fn fixture_resource(ports: &ControlPorts) -> Resource {
        parse_resource(&json!({
            "id": "panneau", "label": "Écran", "url": "https://panel.example.invalid:9443/d/start",
            "paths": ["/d", "/api", "/d"], "methods": ["HEAD", "GET"],
            "networks": ["192.168.1.0/24", "10.0.0.0/8"], "tls_fingerprint": "A".repeat(64),
        }), ports).unwrap()
    }

    #[test]
    fn hashes_the_canonical_definition_and_keeps_the_pin_private() {
        let ports = ControlPorts::new();
        let resource = fixture_resource(&ports);
        let canonical = concat!(
            r#"{"allow_loopback":false,"host":"panel.example.invalid","id":"panneau","label":"Écran","#,
            r#""methods":["GET","HEAD"],"networks":["10.0.0.0/8","192.168.1.0/24"],"#,
            r#""paths":["/api","/d"],"port":9443,"scheme":"https","start":"/d/start","tls_fingerprint":""#,
        );
        let definition = format!("{canonical}{}\"}}", "a".repeat(64));
        let expected = HEXLOWER.encode(&Sha256::digest(definition.as_bytes()));
        assert_eq!(definition_digest(&resource, &ports).unwrap(), expected);
        let mut wire = announce_resource(&resource, &ports).unwrap();
        assert_eq!(wire["definition_digest"], expected);
        assert!(wire.get("tls_fingerprint").is_none());
        assert_eq!(wire["digest"], announcement_digest(&wire, &ports).unwrap());
        wire["paths"] = json!(["/d", "/api"]);
        let parsed = parse_announcement(&wire, &ports).unwrap();
        assert_eq!(parsed.paths, ["/api", "/d"]);
        assert!(
            parsed
                .request_policy(&ports)
                .unwrap()
                .tls_fingerprint()
                .is_empty()
        );
    }

    #[test]
    fn current_assignment_tracks_reapproval_and_nonce_rotation() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE workspaces(id TEXT PRIMARY KEY);
             CREATE TABLE displays(id TEXT PRIMARY KEY, workspace_id TEXT, transport TEXT, ticket TEXT);
             INSERT INTO workspaces VALUES ('origin'), ('separate');
             INSERT INTO displays VALUES ('fixture-owner','origin','remote','owner-ticket'),
                 ('fixture-screen','origin','remote','screen-ticket'),
                 ('fixture-other','separate','remote','other-ticket');",
        ).unwrap();
        db.execute_batch(include_str!("../storage/relay_schema.sql"))
            .unwrap();
        let ports = ControlPorts::new();
        let initial = announce_catalogue(&[fixture_resource(&ports)], &ports).unwrap();
        let entries = parse_catalogue(&initial, &ports).unwrap();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        assert!(
            reconcile(&tx, "origin", "fixture-owner", &entries, 1)
                .unwrap()
                .is_empty()
        );
        let row = resources(&tx, "origin").unwrap().pop().unwrap();
        assert!(!row.enabled);
        enable(&tx, "origin", &row.id, entries[0].digest(), 2).unwrap();
        let secret = [7; 32];
        assert_eq!(
            assign(&tx, &secret, "origin", &row.id, "fixture-other", 3)
                .unwrap_err()
                .code,
            "relay_remote_required",
        );
        let capability = assign(&tx, &secret, "origin", &row.id, "fixture-screen", 3).unwrap();
        tx.commit().unwrap();

        let access = verify_assignment(&db, &secret, &row.host_label, &capability)
            .unwrap()
            .unwrap();
        let tx = db
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .unwrap();
        let renewed = assign(&tx, &secret, "origin", &row.id, "fixture-screen", 4).unwrap();
        assert!(renewed != capability);
        assert!(current_assignment(&tx, &access, None).unwrap().is_none());
        assert!(
            verify_assignment(&tx, &secret, &row.host_label, &renewed)
                .unwrap()
                .is_some()
        );

        let new_resource = parse_resource(&json!({
            "id": "panneau", "label": "Renommé", "url": "https://panel.example.invalid:9443/d/start",
        }), &ports).unwrap();
        let changed = announce_catalogue(&[new_resource], &ports).unwrap();
        let changed = parse_catalogue(&changed, &ports).unwrap();
        assert_eq!(
            reconcile(&tx, "origin", "fixture-owner", &changed, 5).unwrap(),
            [row.id.as_str()]
        );
        let current = resources(&tx, "origin").unwrap().pop().unwrap();
        assert!(!current.enabled);
        assert_eq!(current.approved_digest, entries[0].digest());
        assert!(current.host_label != row.host_label);
        assert_eq!(
            enable(&tx, "origin", &current.id, entries[0].digest(), 6)
                .unwrap_err()
                .code,
            "relay_definition_changed"
        );
        assert_eq!(
            enable(&tx, "origin", &row.id, entries[0].digest(), 6)
                .unwrap_err()
                .code,
            "relay_resource_unknown"
        );
        enable(&tx, "origin", &current.id, changed[0].digest(), 6).unwrap();
        for host in [&row.host_label, &current.host_label] {
            assert!(
                verify_assignment(&tx, &secret, host, &renewed)
                    .unwrap()
                    .is_none()
            );
        }
        let assigned = assign(&tx, &secret, "origin", &current.id, "fixture-screen", 7).unwrap();
        assert!(
            verify_assignment(&tx, &secret, &current.host_label, &assigned)
                .unwrap()
                .is_some()
        );
    }

    #[test]
    fn each_new_definition_gets_an_address_never_used_before() {
        let mut db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE workspaces(id TEXT PRIMARY KEY);
             CREATE TABLE displays(id TEXT PRIMARY KEY, workspace_id TEXT, transport TEXT, ticket TEXT);
             INSERT INTO workspaces VALUES ('origin');
             INSERT INTO displays VALUES ('fixture-owner','origin','remote','owner-ticket');",
        )
        .unwrap();
        db.execute_batch(include_str!("../storage/relay_schema.sql"))
            .unwrap();
        let ports = ControlPorts::new();
        let tx = db.transaction().unwrap();
        let hosts = ["/one", "/two", "/one", "/one"].map(|start| {
            let definition = parse_resource(
                &json!({
                    "id": "page", "label": "Page", "url": format!("https://example.test{start}"),
                }),
                &ports,
            )
            .unwrap();
            let wire = announce_catalogue(&[definition], &ports).unwrap();
            let entries = parse_catalogue(&wire, &ports).unwrap();
            reconcile(&tx, "origin", "fixture-owner", &entries, 1).unwrap();
            resources(&tx, "origin").unwrap().pop().unwrap().host_label
        });
        assert_eq!(BTreeSet::from([&hosts[0], &hosts[1], &hosts[2]]).len(), 3);
        assert_eq!(hosts[2], hosts[3]);
    }
}
