use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[allow(non_camel_case_types)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExpandMode {
    WRITING,
    PASTE,
}

impl ExpandMode {
    pub fn all() -> [ExpandMode; 2] {
        [ExpandMode::PASTE, ExpandMode::WRITING]
    }

    pub fn code_name(self) -> &'static str {
        match self {
            ExpandMode::WRITING => "WRITING",
            ExpandMode::PASTE => "PASTE",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            ExpandMode::WRITING => "WRITING — Teclear",
            ExpandMode::PASTE => "PASTE — Pegar",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            ExpandMode::WRITING => "Escribe carácter por carácter (útil donde bloquean pegar).",
            ExpandMode::PASTE => "Pega al instante conservando el portapapeles.",
        }
    }
}

#[allow(non_camel_case_types)]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActionStep {
    FORMAT_JSON,
    DEDUPE_LINES,
    SORT_LINES,
    TO_LINE { separator: String },
    TO_COLUMN { separator: String },
    SQL_IN_LIST,
    JSON_ARRAY,
    PASTE_ONE_BY_ONE,
}

impl ActionStep {
    pub fn all() -> [ActionStep; 8] {
        [
            ActionStep::FORMAT_JSON,
            ActionStep::DEDUPE_LINES,
            ActionStep::SORT_LINES,
            ActionStep::TO_LINE {
                separator: ",".into(),
            },
            ActionStep::TO_COLUMN {
                separator: r"\t".into(),
            },
            ActionStep::SQL_IN_LIST,
            ActionStep::JSON_ARRAY,
            ActionStep::PASTE_ONE_BY_ONE,
        ]
    }

    pub fn code_name(&self) -> &'static str {
        match self {
            ActionStep::FORMAT_JSON => "FORMAT_JSON",
            ActionStep::DEDUPE_LINES => "DEDUPE_LINES",
            ActionStep::SORT_LINES => "SORT_LINES",
            ActionStep::TO_LINE { .. } => "TO_LINE",
            ActionStep::TO_COLUMN { .. } => "TO_COLUMN",
            ActionStep::SQL_IN_LIST => "SQL_IN_LIST",
            ActionStep::JSON_ARRAY => "JSON_ARRAY",
            ActionStep::PASTE_ONE_BY_ONE => "PASTE_ONE_BY_ONE",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            ActionStep::FORMAT_JSON => "FORMAT_JSON — Formatear JSON",
            ActionStep::DEDUPE_LINES => "DEDUPE_LINES — Quitar líneas duplicadas",
            ActionStep::SORT_LINES => "SORT_LINES — Ordenar líneas (A-Z)",
            ActionStep::TO_LINE { .. } => "TO_LINE — Unir filas",
            ActionStep::TO_COLUMN { .. } => "TO_COLUMN — Separar en filas",
            ActionStep::SQL_IN_LIST => "SQL_IN_LIST — Formato SQL ('a', 'b')",
            ActionStep::JSON_ARRAY => "JSON_ARRAY — Array JSON [\"a\",\"b\"]",
            ActionStep::PASTE_ONE_BY_ONE => "PASTE_ONE_BY_ONE — Pegar uno por uno",
        }
    }

    pub fn description(&self) -> &'static str {
        match self {
            ActionStep::FORMAT_JSON => "Da formato legible al JSON del portapapeles.",
            ActionStep::DEDUPE_LINES => "Elimina filas repetidas y vacías conservando el orden.",
            ActionStep::SORT_LINES => "Ordena las filas alfabéticamente de la A a la Z.",
            ActionStep::TO_LINE { .. } => "Une las filas con el separador que elijas.",
            ActionStep::TO_COLUMN { .. } => {
                "Divide cada fila en campos y los coloca en una columna."
            }
            ActionStep::SQL_IN_LIST => "Agrupa las filas para usarlas en SQL IN ('a', 'b').",
            ActionStep::JSON_ARRAY => "Convierte las filas en una lista JSON [\"a\", \"b\"].",
            ActionStep::PASTE_ONE_BY_ONE => "Pega una fila por ejecución. Siempre va al final.",
        }
    }

    pub fn separator(&self) -> Option<&str> {
        match self {
            Self::TO_LINE { separator } | Self::TO_COLUMN { separator } => Some(separator),
            _ => None,
        }
    }

    pub fn validate(&self) -> Result<(), String> {
        if matches!(self, Self::TO_COLUMN { separator } if separator.is_empty()) {
            return Err("Escribe un separador para TO_COLUMN.".into());
        }
        Ok(())
    }

    fn from_json(value: &Value) -> Result<Self, String> {
        // Legacy steps were plain strings, including TO_LINE without a separator.
        if let Some(code) = value.as_str() {
            return Self::all()
                .into_iter()
                .find(|step| step.code_name() == code)
                .ok_or_else(|| format!("Paso desconocido '{code}'."));
        }
        serde_json::from_value(value.clone()).map_err(|err| format!("Paso inválido: {err}"))
    }
}

/// Interpret only documented escapes. Keep literal spaces and unknown escapes intact.
pub fn decode_separator(raw: &str) -> String {
    let mut chars = raw.chars().peekable();
    let mut out = String::with_capacity(raw.len());
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            let escaped = match chars.peek() {
                Some('t') => '\t',
                Some('s') => ' ',
                Some('\\') => '\\',
                _ => {
                    out.push(ch);
                    continue;
                }
            };
            chars.next();
            out.push(escaped);
        } else {
            out.push(ch);
        }
    }
    out
}

/// Keep the delivery step unique and last, including in hand-edited settings.
pub fn insert_action_step(steps: &mut Vec<ActionStep>, step: ActionStep) {
    if steps.last() == Some(&ActionStep::PASTE_ONE_BY_ONE) {
        if step != ActionStep::PASTE_ONE_BY_ONE {
            steps.insert(steps.len() - 1, step);
        }
    } else {
        steps.push(step);
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum AfterPasteKey {
    #[default]
    None,
    Enter,
    Tab,
    Down,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct OneByOneOptions {
    pub cycle: bool,
    pub after_paste: AfterPasteKey,
}

impl Default for OneByOneOptions {
    fn default() -> Self {
        Self {
            cycle: true,
            after_paste: AfterPasteKey::None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum TriggerMode {
    Immediate,
    OnDelimiter,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MatchMode {
    #[default]
    WordStart,
    Anywhere,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum DelimiterKey {
    Space,
    #[default]
    Tab,
    Enter,
}

impl DelimiterKey {
    pub const ALL: [Self; 3] = [Self::Space, Self::Tab, Self::Enter];

    pub fn label(self) -> &'static str {
        match self {
            Self::Space => "Espacio",
            Self::Tab => "Tab",
            Self::Enter => "Enter",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Snippet {
    pub id: String,
    pub trigger: String,
    pub replacement: String,
    pub mode: ExpandMode,
    pub trigger_mode: TriggerMode,
    pub enabled: bool,
}

impl Snippet {
    pub fn new(
        trigger: impl Into<String>,
        replacement: impl Into<String>,
        mode: ExpandMode,
        trigger_mode: TriggerMode,
    ) -> Self {
        Self {
            id: generate_id(),
            trigger: trigger.into(),
            replacement: replacement.into(),
            mode,
            trigger_mode,
            enabled: true,
        }
    }

    pub fn uses_dynamic_value(&self) -> bool {
        self.replacement.contains("${value}")
    }

    pub fn uses_cursor(&self) -> bool {
        self.mode == ExpandMode::PASTE && self.replacement.contains("${cursor}")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Action {
    pub id: String,
    pub trigger: String,
    pub steps: Vec<ActionStep>,
    pub trigger_mode: TriggerMode,
    pub enabled: bool,
}

impl Action {
    pub fn new(
        trigger: impl Into<String>,
        steps: Vec<ActionStep>,
        trigger_mode: TriggerMode,
    ) -> Self {
        Self {
            id: generate_id(),
            trigger: trigger.into(),
            steps,
            trigger_mode,
            enabled: true,
        }
    }

    pub fn pipeline_summary(&self) -> String {
        self.steps
            .iter()
            .map(|s| s.code_name())
            .collect::<Vec<_>>()
            .join(" → ")
    }
}

fn default_true() -> bool {
    true
}

fn is_true(v: &bool) -> bool {
    *v
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CommandEntry {
    #[serde(rename = "type")]
    mode: ExpandMode,
    value: String,
    activation: TriggerMode,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct ActionEntry {
    steps: Vec<ActionStep>,
    activation: TriggerMode,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    enabled: bool,
}

fn is_zero(v: &usize) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActionFormatOptions {
    pub sql_in_list_max_chars: usize,
    pub to_line_max_chars: usize,
    pub to_line_trailing_comma: bool,
    pub paste_one_by_one: OneByOneOptions,
}

impl Default for ActionFormatOptions {
    fn default() -> Self {
        Self {
            sql_in_list_max_chars: 0,
            to_line_max_chars: 0,
            to_line_trailing_comma: true,
            paste_one_by_one: OneByOneOptions::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SettingsFile {
    commands: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    archived_join_rows: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    actions: BTreeMap<String, ActionEntry>,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    global_enabled: bool,
    #[serde(default)]
    delimiter_key: DelimiterKey,
    #[serde(default)]
    match_mode: MatchMode,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    transparency: bool,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    palette_enabled: bool,
    #[serde(default, skip_serializing_if = "is_zero")]
    sql_in_list_max_chars: usize,
    #[serde(default, skip_serializing_if = "is_zero")]
    to_line_max_chars: usize,
    #[serde(default = "default_true", skip_serializing_if = "is_true")]
    to_line_trailing_comma: bool,
    #[serde(default)]
    paste_one_by_one: OneByOneOptions,
}

#[derive(Debug, Clone)]
pub struct AppConfig {
    // Retired commands never reach the editor, palette or keyboard hook.
    legacy_join_rows: BTreeMap<String, Value>,
    pub snippets: Vec<Snippet>,
    pub actions: Vec<Action>,
    pub global_enabled: bool,
    pub delimiter_key: DelimiterKey,
    pub match_mode: MatchMode,
    pub transparency: bool,
    pub palette_enabled: bool,
    pub action_format: ActionFormatOptions,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            legacy_join_rows: BTreeMap::new(),
            snippets: Vec::new(),
            actions: Vec::new(),
            global_enabled: true,
            delimiter_key: DelimiterKey::default(),
            match_mode: MatchMode::default(),
            transparency: true,
            palette_enabled: true,
            action_format: ActionFormatOptions::default(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct OhanaImportResult {
    pub snippets: Vec<Snippet>,
    #[cfg(test)]
    pub converted_copy_and_complete: usize,
    #[cfg(test)]
    pub skipped_entries: usize,
}

impl AppConfig {
    pub fn settings_dir() -> PathBuf {
        let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        base.join("Unir")
    }

    pub fn settings_path() -> PathBuf {
        Self::settings_dir().join("settings.json")
    }

    pub fn ohana_settings_path() -> PathBuf {
        let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
        base.join("Ohana").join("settings.json")
    }

    pub fn load() -> Self {
        let path = Self::settings_path();
        if let Ok(raw) = fs::read_to_string(&path) {
            return parse_settings_json(&raw).unwrap_or_default();
        }

        let default_cfg = Self::default();
        let _ = default_cfg.save();
        default_cfg
    }

    pub fn to_pretty_json(&self) -> Result<String, String> {
        let mut commands = self.legacy_join_rows.clone();
        let mut archived_join_rows = BTreeMap::new();
        for s in &self.snippets {
            let entry = CommandEntry {
                mode: s.mode,
                value: s.replacement.clone(),
                activation: s.trigger_mode,
                enabled: s.enabled,
            };
            let value = serde_json::to_value(entry).map_err(|e| e.to_string())?;
            // An action uses a separate map. Only a replacement snippet can collide.
            if let Some(old) = commands.insert(s.trigger.clone(), value) {
                archived_join_rows.insert(s.trigger.clone(), old);
            }
        }

        let mut actions = BTreeMap::new();
        for a in &self.actions {
            actions.insert(
                a.trigger.clone(),
                ActionEntry {
                    steps: a.steps.clone(),
                    activation: a.trigger_mode,
                    enabled: a.enabled,
                },
            );
        }

        let file = SettingsFile {
            commands,
            archived_join_rows,
            actions,
            global_enabled: self.global_enabled,
            delimiter_key: self.delimiter_key,
            match_mode: self.match_mode,
            transparency: self.transparency,
            palette_enabled: self.palette_enabled,
            sql_in_list_max_chars: self.action_format.sql_in_list_max_chars,
            to_line_max_chars: self.action_format.to_line_max_chars,
            to_line_trailing_comma: self.action_format.to_line_trailing_comma,
            paste_one_by_one: self.action_format.paste_one_by_one,
        };

        serde_json::to_string_pretty(&file).map_err(|e| e.to_string())
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::settings_path();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let json = self.to_pretty_json()?;
        fs::write(&path, json).map_err(|e| e.to_string())
    }
}

pub fn parse_ohana_settings_json(raw: &str) -> Result<OhanaImportResult, String> {
    let root: Value =
        serde_json::from_str(raw).map_err(|e| format!("El JSON de Ohana no es válido: {e}"))?;

    let root_obj = root
        .as_object()
        .ok_or_else(|| "El archivo de Ohana debe ser un objeto JSON.".to_string())?;

    let commands_map = root_obj
        .get("commands")
        .and_then(|v| v.as_object())
        .ok_or_else(|| {
            "El archivo de Ohana no contiene la propiedad \"commands\" como objeto.".to_string()
        })?;

    let mut snippets = Vec::with_capacity(commands_map.len());
    #[cfg(test)]
    let mut converted_copy_and_complete = 0usize;
    #[cfg(test)]
    let mut skipped_entries = 0usize;

    for (trigger, entry_val) in commands_map {
        let clean_trigger = trigger.trim();
        if clean_trigger.is_empty() || clean_trigger.chars().any(|c| c.is_whitespace()) {
            #[cfg(test)]
            {
                skipped_entries += 1;
            }
            continue;
        }

        let Some(entry) = entry_val.as_object() else {
            #[cfg(test)]
            {
                skipped_entries += 1;
            }
            continue;
        };

        let Some(type_str) = entry.get("type").and_then(|v| v.as_str()) else {
            #[cfg(test)]
            {
                skipped_entries += 1;
            }
            continue;
        };

        let mode = match type_str.trim().to_uppercase().as_str() {
            "COPY_AND_COMPLETE" => {
                #[cfg(test)]
                {
                    converted_copy_and_complete += 1;
                }
                ExpandMode::PASTE
            }
            "PASTE" => ExpandMode::PASTE,
            "WRITING" => ExpandMode::WRITING,
            _ => {
                #[cfg(test)]
                {
                    skipped_entries += 1;
                }
                continue;
            }
        };

        let value_str = match entry.get("value").and_then(|v| v.as_str()) {
            Some(v) => v,
            None => {
                #[cfg(test)]
                {
                    skipped_entries += 1;
                }
                continue;
            }
        };

        let trigger_mode = match entry.get("activation").and_then(|v| v.as_str()) {
            Some(s) => match s.trim().to_uppercase().as_str() {
                "ON_DELIMITER" | "DELIMITER" | "DELIMITADOR" => TriggerMode::OnDelimiter,
                _ => TriggerMode::Immediate,
            },
            None => TriggerMode::Immediate,
        };

        let enabled = entry
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let mut snippet = Snippet::new(clean_trigger, value_str, mode, trigger_mode);
        snippet.enabled = enabled;
        snippets.push(snippet);
    }

    Ok(OhanaImportResult {
        snippets,
        #[cfg(test)]
        converted_copy_and_complete,
        #[cfg(test)]
        skipped_entries,
    })
}

fn parse_activation(
    entry: &serde_json::Map<String, Value>,
    label: &str,
) -> Result<TriggerMode, String> {
    match entry.get("activation") {
        None | Some(Value::Null) => Ok(TriggerMode::Immediate),
        Some(Value::String(s)) => match s.trim().to_uppercase().as_str() {
            "IMMEDIATE" | "INMEDIATO" => Ok(TriggerMode::Immediate),
            "ON_DELIMITER" | "DELIMITER" | "DELIMITADOR" => Ok(TriggerMode::OnDelimiter),
            other => Err(format!(
                "Valor de \"activation\" inválido ('{other}') en '{label}'. Usa IMMEDIATE o ON_DELIMITER."
            )),
        },
        Some(_) => Err(format!(
            "La llave \"activation\" en '{label}' debe ser un texto (IMMEDIATE o ON_DELIMITER)."
        )),
    }
}

fn parse_settings_json(raw: &str) -> Result<AppConfig, String> {
    let root: Value = serde_json::from_str(raw).map_err(|e| format!("JSON inválido: {e}"))?;

    let root_obj = root.as_object().ok_or_else(|| {
        "El archivo JSON debe ser un objeto con la llave \"commands\".".to_string()
    })?;

    let global_enabled = root_obj
        .get("global_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let delimiter_key = root_obj
        .get("delimiter_key")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    let match_mode = root_obj
        .get("match_mode")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();

    let transparency = root_obj
        .get("transparency")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let palette_enabled = root_obj
        .get("palette_enabled")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let sql_in_list_max_chars = root_obj
        .get("sql_in_list_max_chars")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;

    let to_line_max_chars = root_obj
        .get("to_line_max_chars")
        .and_then(|v| v.as_u64())
        .unwrap_or(0) as usize;

    let to_line_trailing_comma = root_obj
        .get("to_line_trailing_comma")
        .and_then(|v| v.as_bool())
        .unwrap_or(true);

    let action_format = ActionFormatOptions {
        sql_in_list_max_chars,
        to_line_max_chars,
        to_line_trailing_comma,
        paste_one_by_one: root_obj
            .get("paste_one_by_one")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default(),
    };

    let commands_val = root_obj
        .get("commands")
        .ok_or_else(|| "Falta la llave obligatoria \"commands\" en el JSON.".to_string())?;

    let commands_map = commands_val
        .as_object()
        .ok_or_else(|| "La llave \"commands\" debe ser un objeto JSON.".to_string())?;

    let mut snippets = Vec::with_capacity(commands_map.len());
    let mut legacy_join_rows = BTreeMap::new();
    if let Some(archived) = root_obj
        .get("archived_join_rows")
        .and_then(Value::as_object)
    {
        for (trigger, entry) in archived {
            if entry.get("type").and_then(Value::as_str) == Some("JOIN_ROWS") {
                legacy_join_rows.insert(trigger.clone(), entry.clone());
            }
        }
    }

    for (trigger, entry_val) in commands_map {
        if entry_val.get("type").and_then(Value::as_str) == Some("JOIN_ROWS") {
            legacy_join_rows.insert(trigger.clone(), entry_val.clone());
            continue;
        }
        let clean_trigger = trigger.trim();
        if clean_trigger.is_empty() || clean_trigger.chars().any(|c| c.is_whitespace()) {
            return Err(format!(
                "El atajo '{trigger}' es inválido (no puede estar vacío ni tener espacios)."
            ));
        }

        let entry = entry_val.as_object().ok_or_else(|| {
            format!("El atajo '{trigger}' debe ser un objeto JSON con \"type\" y \"value\".")
        })?;

        let type_str = entry.get("type").and_then(|v| v.as_str()).ok_or_else(|| {
            format!("El atajo '{trigger}' debe contener la llave obligatoria \"type\" (string).")
        })?;

        let mode = match type_str {
            "WRITING" => ExpandMode::WRITING,
            "PASTE" => ExpandMode::PASTE,
            other => {
                return Err(format!(
                    "Tipo '{other}' no válido en '{trigger}'. Usa WRITING o PASTE."
                ));
            }
        };

        let value_str = entry.get("value").and_then(|v| v.as_str()).ok_or_else(|| {
            format!("El atajo '{trigger}' debe contener la llave obligatoria \"value\" (string).")
        })?;

        let trigger_mode = parse_activation(entry, trigger)?;
        let enabled = entry
            .get("enabled")
            .and_then(|v| v.as_bool())
            .unwrap_or(true);

        let mut snippet = Snippet::new(clean_trigger, value_str, mode, trigger_mode);
        snippet.enabled = enabled;
        snippets.push(snippet);
    }

    let parsed_actions = if let Some(actions_val) = root_obj.get("actions") {
        let actions_map = actions_val
            .as_object()
            .ok_or_else(|| "La llave \"actions\" debe ser un objeto JSON.".to_string())?;

        let mut actions = Vec::with_capacity(actions_map.len());
        for (trigger, entry_val) in actions_map {
            let clean_trigger = trigger.trim();
            if clean_trigger.is_empty() || clean_trigger.chars().any(|c| c.is_whitespace()) {
                return Err(format!(
                    "El atajo de acción '{trigger}' es inválido (no puede estar vacío ni tener espacios)."
                ));
            }

            let entry = entry_val.as_object().ok_or_else(|| {
                format!("La acción '{trigger}' debe ser un objeto JSON con \"steps\".")
            })?;

            let steps_arr = entry
                .get("steps")
                .and_then(|v| v.as_array())
                .ok_or_else(|| {
                    format!("La acción '{trigger}' debe contener un arreglo \"steps\".")
                })?;

            if steps_arr.is_empty() {
                return Err(format!(
                    "La acción '{trigger}' debe tener al menos un paso en \"steps\"."
                ));
            }

            let mut steps = Vec::with_capacity(steps_arr.len());
            for step_val in steps_arr {
                let step = ActionStep::from_json(step_val)
                    .map_err(|err| format!("Acción '{trigger}': {err}"))?;

                insert_action_step(&mut steps, step);
            }

            let trigger_mode = parse_activation(entry, trigger)?;
            let enabled = entry
                .get("enabled")
                .and_then(|v| v.as_bool())
                .unwrap_or(true);

            let mut action = Action::new(clean_trigger, steps, trigger_mode);
            action.enabled = enabled;
            actions.push(action);
        }
        actions
    } else {
        Vec::new()
    };

    Ok(AppConfig {
        legacy_join_rows,
        snippets,
        actions: parsed_actions,
        global_enabled,
        delimiter_key,
        match_mode,
        transparency,
        palette_enabled,
        action_format,
    })
}

/// Executes an Action pipeline step-by-step on the clipboard text.
pub fn run_action_pipeline(
    steps: &[ActionStep],
    input: &str,
    opts: ActionFormatOptions,
) -> Result<String, String> {
    if steps.is_empty() {
        return Err("La acción no tiene pasos configurados.".into());
    }
    let mut current = input.to_string();
    for step in steps {
        current = execute_action_step(step, &current, opts)?;
    }
    Ok(current)
}

fn non_empty_trimmed_lines(input: &str) -> Vec<&str> {
    input
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect()
}

fn format_sql_in_list(lines: &[&str], max_chars: usize) -> String {
    let quoted: Vec<String> = lines
        .iter()
        .map(|line| format!("'{}'", line.replace('\'', "''")))
        .collect();

    if max_chars == 0 || quoted.len() <= 1 {
        return format!("({})", quoted.join(", "));
    }

    let mut out_lines: Vec<String> = Vec::new();
    let mut current = format!("({}", quoted[0]);
    let last_idx = quoted.len() - 1;

    for (idx, item) in quoted.iter().enumerate().skip(1) {
        let extra = 2 + item.chars().count() + usize::from(idx == last_idx);
        if current.chars().count() + extra <= max_chars {
            current.push_str(", ");
            current.push_str(item);
        } else {
            current.push(',');
            out_lines.push(current);
            current = item.clone();
        }
    }

    current.push(')');
    out_lines.push(current);
    out_lines.join("\n")
}

fn format_to_line(lines: &[&str], separator: &str, max_chars: usize, trailing: bool) -> String {
    if max_chars == 0 || lines.len() <= 1 {
        return lines.join(separator);
    }

    let width = separator.chars().count();
    let mut output = lines[0].to_owned();
    let mut used = lines[0].chars().count();
    for (index, item) in lines.iter().enumerate().skip(1) {
        let item_len = item.chars().count();
        let tail = if trailing && index + 1 < lines.len() {
            width
        } else {
            0
        };
        if used + width + item_len + tail > max_chars {
            if trailing {
                output.push_str(separator);
            }
            output.push('\n');
            used = 0;
        } else {
            output.push_str(separator);
            used += width;
        }
        output.push_str(item);
        used += item_len;
    }
    output
}

fn execute_action_step(
    step: &ActionStep,

    input: &str,
    opts: ActionFormatOptions,
) -> Result<String, String> {
    match step {
        // The worker selects one of these rows. Previewing must never advance a cursor.
        ActionStep::PASTE_ONE_BY_ONE => Ok(non_empty_trimmed_lines(input).join("\n")),
        ActionStep::FORMAT_JSON => {
            let trimmed = input.trim();
            if trimmed.is_empty() {
                return Err("El portapapeles está vacío; copia un JSON primero.".into());
            }
            let parsed: Value = serde_json::from_str(trimmed)
                .map_err(|e| format!("El portapapeles no contiene un JSON válido: {e}"))?;
            serde_json::to_string_pretty(&parsed)
                .map_err(|e| format!("Error al formatear JSON: {e}"))
        }
        ActionStep::DEDUPE_LINES => {
            let mut seen = HashSet::new();
            let mut unique = Vec::new();
            for line in non_empty_trimmed_lines(input) {
                if seen.insert(line) {
                    unique.push(line);
                }
            }
            Ok(unique.join("\n"))
        }
        ActionStep::SORT_LINES => {
            let mut lines = non_empty_trimmed_lines(input);
            lines.sort_by(|a, b| {
                a.to_lowercase()
                    .cmp(&b.to_lowercase())
                    .then_with(|| a.cmp(b))
            });
            Ok(lines.join("\n"))
        }
        ActionStep::TO_LINE { separator } => {
            let lines = non_empty_trimmed_lines(input);
            if lines.is_empty() {
                return Err("El portapapeles no tiene filas para convertir con TO_LINE.".into());
            }
            Ok(format_to_line(
                &lines,
                &decode_separator(separator),
                opts.to_line_max_chars,
                opts.to_line_trailing_comma,
            ))
        }
        ActionStep::TO_COLUMN { separator } => {
            step.validate()?;
            let separator = decode_separator(separator);
            let fields: Vec<_> = input
                .lines()
                .flat_map(|row| row.split(separator.as_str()))
                .map(str::trim)
                .filter(|field| !field.is_empty())
                .collect();
            Ok(fields.join("\n"))
        }

        ActionStep::SQL_IN_LIST => {
            let lines = non_empty_trimmed_lines(input);
            if lines.is_empty() {
                return Err("El portapapeles no tiene filas para convertir a SQL_IN_LIST.".into());
            }
            Ok(format_sql_in_list(&lines, opts.sql_in_list_max_chars))
        }
        ActionStep::JSON_ARRAY => {
            let lines = non_empty_trimmed_lines(input);
            if lines.is_empty() {
                return Err("El portapapeles no tiene filas para convertir a JSON_ARRAY.".into());
            }
            serde_json::to_string(&lines)
                .map_err(|e| format!("Error al crear el arreglo JSON: {e}"))
        }
    }
}

/// Resolves `${value}` and `${cursor}` for PASTE mode.
/// Returns `(final_text_to_paste, left_arrow_steps_after_paste)`.
pub fn resolve_paste_template(template: &str, clipboard_value: &str) -> (String, usize) {
    let with_value = template.replace("${value}", clipboard_value);
    if let Some(pos) = with_value.find("${cursor}") {
        let before = &with_value[..pos];
        let after_raw = &with_value[pos + "${cursor}".len()..];
        let after = after_raw.replace("${cursor}", "");
        let normalized_after = after.replace("\r\n", "\n");
        let left_moves = normalized_after.chars().count();
        (format!("{before}{after}"), left_moves)
    } else {
        (with_value, 0)
    }
}

/// Resolves `${value}` for WRITING mode.
pub fn resolve_writing_template(template: &str, clipboard_value: &str) -> String {
    template.replace("${value}", clipboard_value)
}

pub fn generate_id() -> String {
    static COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    format!("item-{nanos}-{seq}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sequential_pipeline_prepares_excel_rows_in_order() {
        use ActionStep::*;
        let mut steps = Vec::new();
        for step in [PASTE_ONE_BY_ONE, DEDUPE_LINES, SORT_LINES, PASTE_ONE_BY_ONE] {
            insert_action_step(&mut steps, step);
        }
        assert_eq!(steps, [DEDUPE_LINES, SORT_LINES, PASTE_ONE_BY_ONE]);
        let excel = "SN003\r\nSN001\r\nSN002\r\nSN001\r\nSN003\r\n";
        let result = run_action_pipeline(&steps, excel, Default::default()).unwrap();
        assert_eq!(result, "SN001\nSN002\nSN003");
        let raw = run_action_pipeline(
            &[PASTE_ONE_BY_ONE],
            "  A \r\n\r\nB\n A\n ",
            Default::default(),
        )
        .unwrap();
        assert_eq!(raw, "A\nB\nA");
    }

    #[test]
    fn sequential_settings_are_backward_compatible_and_round_trip() {
        let legacy = parse_settings_json(r#"{"commands":{}}"#)
            .unwrap()
            .action_format;
        assert!(legacy.paste_one_by_one.cycle);
        assert_eq!(legacy.paste_one_by_one.after_paste, AfterPasteKey::None);
        let mut cfg = AppConfig::default();
        cfg.actions.push(Action::new(
            ";sn",
            vec![ActionStep::SORT_LINES, ActionStep::PASTE_ONE_BY_ONE],
            TriggerMode::Immediate,
        ));
        for key in [
            AfterPasteKey::None,
            AfterPasteKey::Enter,
            AfterPasteKey::Tab,
            AfterPasteKey::Down,
        ] {
            cfg.action_format.paste_one_by_one = OneByOneOptions {
                cycle: false,
                after_paste: key,
            };
            let json = cfg.to_pretty_json().unwrap();
            let loaded = parse_settings_json(&json).unwrap();
            assert_eq!(loaded.actions[0].steps, cfg.actions[0].steps);
            let format = loaded.action_format;

            assert_eq!(format, cfg.action_format);
        }
    }

    #[test]
    fn delimiter_defaults_to_tab_and_is_independent_of_after_paste() {
        for raw in [
            r#"{"commands":{}}"#,
            r#"{"commands":{},"delimiter_key":"DOWN"}"#,
        ] {
            assert_eq!(
                parse_settings_json(raw).unwrap().delimiter_key,
                DelimiterKey::Tab
            );
        }
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.delimiter_key, DelimiterKey::Tab);
        cfg.action_format.paste_one_by_one.after_paste = AfterPasteKey::Down;
        for key in DelimiterKey::ALL {
            cfg.delimiter_key = key;
            let loaded = parse_settings_json(&cfg.to_pretty_json().unwrap()).unwrap();
            assert_eq!(loaded.delimiter_key, key);
            assert_eq!(loaded.action_format, cfg.action_format);
        }
    }

    #[test]
    fn matching_defaults_to_word_start_and_round_trips() {
        let mut cfg = AppConfig::default();
        assert_eq!(cfg.match_mode, MatchMode::WordStart);
        for raw in [
            r#"{"commands":{}}"#,
            r#"{"commands":{},"match_mode":"UNKNOWN"}"#,
        ] {
            assert_eq!(
                parse_settings_json(raw).unwrap().match_mode,
                MatchMode::WordStart
            );
        }
        cfg.delimiter_key = DelimiterKey::Enter;
        for mode in [MatchMode::WordStart, MatchMode::Anywhere] {
            cfg.match_mode = mode;
            let loaded = parse_settings_json(&cfg.to_pretty_json().unwrap()).unwrap();
            assert_eq!(loaded.match_mode, mode);
            assert_eq!(loaded.delimiter_key, DelimiterKey::Enter);
        }
    }

    #[test]
    fn default_config_starts_empty() {
        let cfg = AppConfig::default();
        assert!(cfg.snippets.is_empty());
        assert!(cfg.actions.is_empty());
    }

    #[test]
    fn parse_valid_json_with_commands_and_actions() {
        let json = r#"{
            "commands": {
                "qwe": {
                    "type": "PASTE",
                    "value": "hugo@micorreo.com"
                },
                ";firma": {
                    "type": "WRITING",
                    "value": "Hola",
                    "activation": "ON_DELIMITER"
                }
            },
            "actions": {
                "jeson": {
                    "steps": ["FORMAT_JSON"]
                },
                ";sql": {
                    "steps": ["DEDUPE_LINES", "SORT_LINES", "SQL_IN_LIST"],
                    "activation": "ON_DELIMITER"
                }
            }
        }"#;

        let parsed = parse_settings_json(json).expect("should parse");
        assert_eq!(parsed.snippets.len(), 2);
        let actions = parsed.actions;
        assert_eq!(actions.len(), 2);

        let jeson = actions.iter().find(|a| a.trigger == "jeson").unwrap();
        assert_eq!(jeson.steps, vec![ActionStep::FORMAT_JSON]);
        assert_eq!(jeson.trigger_mode, TriggerMode::Immediate);

        let sql = actions.iter().find(|a| a.trigger == ";sql").unwrap();
        assert_eq!(
            sql.steps,
            vec![
                ActionStep::DEDUPE_LINES,
                ActionStep::SORT_LINES,
                ActionStep::SQL_IN_LIST
            ]
        );
        assert_eq!(sql.trigger_mode, TriggerMode::OnDelimiter);
    }

    #[test]
    fn reject_missing_required_keys() {
        let missing_value = r#"{ "commands": { "qwe": { "type": "PASTE" } } }"#;
        assert!(parse_settings_json(missing_value).is_err());

        let missing_type = r#"{ "commands": { "qwe": { "value": "hola" } } }"#;
        assert!(parse_settings_json(missing_type).is_err());

        let empty_steps = r#"{ "commands": {}, "actions": { "jeson": { "steps": [] } } }"#;
        assert!(parse_settings_json(empty_steps).is_err());
    }

    #[test]
    fn action_pipelines_dedupe_sort_sql_and_json_array() {
        let opts = ActionFormatOptions::default();
        let raw = "pera\r\n manzana \n\npera\nbanana";
        let sql = run_action_pipeline(
            &[
                ActionStep::DEDUPE_LINES,
                ActionStep::SORT_LINES,
                ActionStep::SQL_IN_LIST,
            ],
            raw,
            opts,
        )
        .unwrap();
        assert_eq!(sql, "('banana', 'manzana', 'pera')");

        let arr = run_action_pipeline(
            &[
                ActionStep::DEDUPE_LINES,
                ActionStep::SORT_LINES,
                ActionStep::JSON_ARRAY,
            ],
            raw,
            opts,
        )
        .unwrap();
        assert_eq!(arr, r#"["banana","manzana","pera"]"#);

        let to_line = run_action_pipeline(
            &[
                ActionStep::DEDUPE_LINES,
                ActionStep::SORT_LINES,
                ActionStep::TO_LINE {
                    separator: ",".into(),
                },
            ],
            raw,
            opts,
        )
        .unwrap();
        assert_eq!(to_line, "banana,manzana,pera");

        let pretty_arr = run_action_pipeline(
            &[
                ActionStep::DEDUPE_LINES,
                ActionStep::SORT_LINES,
                ActionStep::JSON_ARRAY,
                ActionStep::FORMAT_JSON,
            ],
            raw,
            opts,
        )
        .unwrap();
        assert!(pretty_arr.contains('\n'));
    }

    #[test]
    fn line_wrapping_for_sql_in_list_and_to_line() {
        let raw = "banana\nmanzana\npera\nuva";

        let sql_wrapped = run_action_pipeline(
            &[ActionStep::SQL_IN_LIST],
            raw,
            ActionFormatOptions {
                sql_in_list_max_chars: 25,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(sql_wrapped, "('banana', 'manzana',\n'pera', 'uva')");

        let to_line_with_comma = run_action_pipeline(
            &[ActionStep::TO_LINE {
                separator: ",".into(),
            }],
            raw,
            ActionFormatOptions {
                to_line_max_chars: 16,
                to_line_trailing_comma: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(to_line_with_comma, "banana,manzana,\npera,uva");

        let to_line_without_comma = run_action_pipeline(
            &[ActionStep::TO_LINE {
                separator: ",".into(),
            }],
            raw,
            ActionFormatOptions {
                to_line_max_chars: 16,
                to_line_trailing_comma: false,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(to_line_without_comma, "banana,manzana\npera,uva");

        // Long single item must never be split
        let long_item = run_action_pipeline(
            &[ActionStep::SQL_IN_LIST],
            "identificador_muy_largo_12345\ncorto",
            ActionFormatOptions {
                sql_in_list_max_chars: 10,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(long_item, "('identificador_muy_largo_12345',\n'corto')");
    }

    #[test]
    fn format_json_valid_and_invalid() {
        let opts = ActionFormatOptions::default();
        let formatted =
            run_action_pipeline(&[ActionStep::FORMAT_JSON], r#"{"a":1,"b":[2,3]}"#, opts).unwrap();
        assert!(formatted.contains("\"a\": 1"));
        assert!(run_action_pipeline(&[ActionStep::FORMAT_JSON], "no es json", opts).is_err());
    }

    #[test]
    fn resolve_paste_value_and_cursor() {
        let (text, moves) = resolve_paste_template("SELECT ${cursor} FROM ${value};", "users");
        assert_eq!(text, "SELECT  FROM users;");
        assert_eq!(moves, " FROM users;".chars().count());
    }

    fn column(separator: &str) -> ActionStep {
        ActionStep::TO_COLUMN {
            separator: separator.into(),
        }
    }

    fn line(separator: &str) -> ActionStep {
        ActionStep::TO_LINE {
            separator: separator.into(),
        }
    }

    #[test]
    fn column_splits_rows_in_order_trims_and_ignores_empty_fields() {
        let raw = " SN003\t SN001\t\t SN002 \r\n\tSN001\t SN003\t\r\n";
        let output = run_action_pipeline(&[column(r"\t")], raw, Default::default()).unwrap();
        assert_eq!(output, "SN003\nSN001\nSN002\nSN001\nSN003");
        let pipeline = [
            column(r"\t"),
            ActionStep::DEDUPE_LINES,
            ActionStep::SORT_LINES,
            ActionStep::PASTE_ONE_BY_ONE,
        ];
        assert_eq!(
            run_action_pipeline(&pipeline, raw, Default::default()).unwrap(),
            "SN001\nSN002\nSN003"
        );
        assert_eq!(
            run_action_pipeline(&[column("||")], " a|||| b\n || c ", Default::default()).unwrap(),
            "a\nb\nc"
        );
        assert_eq!(
            run_action_pipeline(&[column(" - ")], "a-b - c", Default::default()).unwrap(),
            "a-b\nc"
        );
        assert!(run_action_pipeline(&[column("")], raw, Default::default()).is_err());
    }

    #[test]
    fn changing_a_separator_restarts_the_sequential_action() {
        let mut state = crate::sequence::PasteSequences::default();
        state.observe(10);
        let raw = "A:B|C:D";
        for (separator, expected) in [(":", "A"), (":", "B|C"), ("|", "A:B")] {
            let steps = vec![column(separator), ActionStep::PASTE_ONE_BY_ONE];
            let rows = state
                .prepare(";x", steps.clone(), || {
                    run_action_pipeline(&steps, raw, Default::default())
                })
                .unwrap();
            assert!(rows.paste(false, |row| row == expected));
        }
    }

    #[test]
    fn separators_are_literal_except_for_documented_escapes() {
        assert_eq!(decode_separator(r"\t\s\\\q"), "\t \\\\q");
        assert_eq!(decode_separator(r"\\t"), r"\t");
        assert_eq!(decode_separator(r"\s - \s"), "  -  ");
        let raw = " 101\r\n 102 \n\n103\r\n";
        for (sep, expected) in [
            ("", "101102103"),
            (" | ", "101 | 102 | 103"),
            (r"\t", "101\t102\t103"),
            (r"\s", "101 102 103"),
        ] {
            assert_eq!(
                run_action_pipeline(&[line(sep)], raw, Default::default()).unwrap(),
                expected
            );
        }
    }

    #[test]
    fn global_wrap_counts_the_selected_separator() {
        let mut opts = ActionFormatOptions {
            to_line_max_chars: 6,
            ..Default::default()
        };
        assert_eq!(
            run_action_pipeline(&[line("→ ")], "A\nB\nC", opts).unwrap(),
            "A→ B→ \nC"
        );
        opts.to_line_trailing_comma = false;
        assert_eq!(
            run_action_pipeline(&[line("→ ")], "A\nB\nC", opts).unwrap(),
            "A→ B\nC"
        );
        assert_eq!(
            run_action_pipeline(&[line("")], "abc\ndef\ng", opts).unwrap(),
            "abcdef\ng"
        );
    }

    #[test]
    fn old_line_defaults_to_comma_and_each_step_round_trips() {
        let mut cfg = parse_settings_json(
            r#"{"commands":{},"actions":{
            ";old":{"steps":["TO_LINE"]},
            ";col":{"steps":["TO_COLUMN"]}
        }}"#,
        )
        .unwrap();
        assert_eq!(
            cfg.actions
                .iter()
                .find(|a| a.trigger == ";old")
                .unwrap()
                .steps,
            [line(",")]
        );
        assert_eq!(
            cfg.actions
                .iter()
                .find(|a| a.trigger == ";col")
                .unwrap()
                .steps,
            [column(r"\t")]
        );
        let steps = vec![column("::"), line(" | "), column(" | "), line("")];
        cfg.actions
            .push(Action::new(";new", steps.clone(), TriggerMode::Immediate));
        let loaded = parse_settings_json(&cfg.to_pretty_json().unwrap()).unwrap();
        let action = loaded.actions.iter().find(|a| a.trigger == ";new").unwrap();
        assert_eq!(action.steps, steps);
        assert_eq!(
            run_action_pipeline(&action.steps, "x::y::z", loaded.action_format).unwrap(),
            "xyz"
        );
    }

    #[test]
    fn retired_join_rows_stays_inactive_and_survives_trigger_reuse() {
        let raw = r#"{"commands":{
            ";j":{"type":"JOIN_ROWS","value":" | ","extra":17},
            ";x":{"type":"PASTE","value":"abc"}
        }}"#;
        let mut cfg = parse_settings_json(raw).unwrap();
        assert_eq!(cfg.snippets.len(), 1);
        assert_eq!(cfg.snippets[0].trigger, ";x");
        assert!(cfg.actions.is_empty());
        cfg.actions
            .push(Action::new(";j", vec![line(",")], TriggerMode::Immediate));
        let saved = cfg.to_pretty_json().unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&saved).unwrap()["commands"][";j"],
            serde_json::from_str::<Value>(raw).unwrap()["commands"][";j"]
        );
        let mut cfg = parse_settings_json(&saved).unwrap();
        assert_eq!(cfg.actions[0].trigger, ";j");
        assert_eq!(cfg.snippets.len(), 1);
        cfg.actions.clear();
        cfg.snippets.push(Snippet::new(
            ";j",
            "new",
            ExpandMode::PASTE,
            TriggerMode::Immediate,
        ));
        let cfg = parse_settings_json(&cfg.to_pretty_json().unwrap()).unwrap();
        assert_eq!(cfg.legacy_join_rows[";j"]["extra"], 17);
        assert_eq!(
            cfg.snippets
                .iter()
                .find(|s| s.trigger == ";j")
                .unwrap()
                .replacement,
            "new"
        );
    }

    #[test]
    fn parse_ohana_ignores_extra_fields_and_converts_copy_and_complete() {
        let ohana_json = r#"{
            "appName": "Ohana",
            "unrelatedSetting": 42,
            "shortcuts": ["a", "b"],
            "commands": {
                ";mail": {
                    "type": "COPY_AND_COMPLETE",
                    "value": "hugo@ohana.dev",
                    "extraProp": true
                },
                ";pass": {
                    "type": "WRITING",
                    "value": "secreto",
                    "activation": "ON_DELIMITER",
                    "enabled": false
                },
                ";join": {
                    "type": "JOIN_ROWS",
                    "value": ","
                }
            }
        }"#;

        let res = parse_ohana_settings_json(ohana_json).expect("should parse Ohana JSON");
        assert_eq!(res.snippets.len(), 2);
        assert_eq!(res.converted_copy_and_complete, 1);
        assert_eq!(res.skipped_entries, 1);

        let mail = res.snippets.iter().find(|s| s.trigger == ";mail").unwrap();
        assert_eq!(mail.mode, ExpandMode::PASTE);
        assert_eq!(mail.replacement, "hugo@ohana.dev");
        assert_eq!(mail.trigger_mode, TriggerMode::Immediate);
        assert!(mail.enabled);

        let pass = res.snippets.iter().find(|s| s.trigger == ";pass").unwrap();
        assert_eq!(pass.mode, ExpandMode::WRITING);
        assert_eq!(pass.trigger_mode, TriggerMode::OnDelimiter);
        assert!(!pass.enabled);
    }
}
