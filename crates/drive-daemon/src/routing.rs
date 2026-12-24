//! The storage that a folder names for its new versions, for the command
//! line. The window uses the shared views `folderPlacement` and
//! `placeFolder`.

use serde_json::{json, Value};

use crate::daemon::Daemon;

impl Daemon {
    /// Shows the storage of a folder, or sets it: `targets` in their order,
    /// or none to inherit again.
    pub fn folder_placement(
        &self,
        path: &str,
        targets: Option<Vec<String>>,
    ) -> Result<Value, String> {
        let coverage = match (self.coverage(), &targets) {
            (Ok(c), _) => c,
            (Err(e), Some(_)) => return Err(e),
            (Err(_), None) => Value::Null,
        };
        if let Some(targets) = &targets {
            let known: Vec<&str> = coverage["targets"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|t| t["targetId"].as_str())
                .collect();
            if let Some(t) = targets.iter().find(|t| !known.contains(&t.as_str())) {
                return Err(format!("no storage {t}; there are: {}", known.join(", ")));
            }
            self.owner_session(|s, _| {
                let id = s.resolve(path).map_err(|e| e.message)?;
                let req = json!({ "id": id.hex(), "targets": targets });
                drive_client::placement::set(s, &req).map_err(|e| e.message)
            })?;
        }
        let s = self.last()?;
        let id = s.resolve(path).map_err(|e| e.message)?;
        let mut v =
            drive_client::placement::show(&s, &json!({ "id": id.hex() })).map_err(|e| e.message)?;
        v["path"] = json!(path);
        v["spread"] = coverage["placement"]["spread"].clone();
        Ok(v)
    }
}
