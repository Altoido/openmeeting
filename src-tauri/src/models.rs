use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Meeting {
    pub id: String,
    pub title: String,
    pub created_at: f64,
    pub duration: f64,
    pub audio_file: String,
    pub original_file_name: Option<String>,
    pub source: String,         // recording | imported
    pub status: String,         // recorded queued preparing transcribing identifying naming summarizing ready transcribed failed interrupted
    pub status_detail: String,
    pub progress: f64,
    pub language: String,
    pub collection_id: Option<String>,
    pub is_favorite: bool,
    pub is_archived: bool,
    pub user_notes: String,
    pub template_id: String,
    pub stereo_sources: bool,
    pub transcribed_until: f64,
    pub title_user_set: bool,
    pub tags: Vec<String>,
    /// how many people were speaking, if the user said (0 = detect automatically)
    pub num_speakers: i64,
    /// speaker identification: "" not done yet · "naming" waiting for names · "named" · "skipped" · "off"
    pub speakers_state: String,
    /// audio clean-up before transcribing: 0 = follow Settings, 1 = on, 2 = off (chosen when recording/importing)
    pub enhance_audio: i64,
    /// where the meeting's date (created_at) came from: "recorded" (made in the app), "file" (date inside the
    /// file), "name" (file name), "file-time", "manual", "import" (no date found) or "" (older, not checked yet)
    pub date_source: String,
    /// what this meeting was for, in the user's words — helps the AI read the transcript
    pub context: String,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Segment {
    pub id: i64,
    pub index: i64,
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub original_text: String,
    pub speaker: Option<String>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ActionItem {
    pub id: String,
    pub meeting_id: String,
    pub task: String,
    pub owner: String,
    pub due: String,
    pub priority: String,
    pub done: bool,
    pub notes: String,
    pub source_time: Option<f64>,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub id: i64,
    pub template_id: String,
    pub template_name: String,
    pub markdown: String,
    pub structured_json: String,
    pub model_name: String,
    pub created_at: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct ChatMessage {
    pub id: i64,
    pub meeting_id: Option<String>,
    pub role: String,
    pub content: String,
    pub created_at: f64,
}

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Highlight { pub id: i64, pub time: f64, pub label: String }

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Collection { pub id: String, pub name: String }

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct SearchHit { pub meeting_id: String, pub kind: String, pub r#ref: String, pub snippet: String }

/// Structured facts extracted from a transcript. Lenient: missing fields default to empty.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Notes {
    pub purpose: String,
    pub executive_summary: String,
    pub topics: Vec<Topic>,
    pub decisions: Vec<Decision>,
    pub action_items: Vec<Action>,
    pub open_questions: Vec<String>,
    pub next_steps: Vec<String>,
    pub quotes: Vec<Quote>,
}
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Topic { pub title: String, pub details: Vec<String> }
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Decision { pub decision: String, pub timestamp: Option<String>, #[serde(skip_serializing_if = "String::is_empty")] pub evidence: String }
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Action { pub task: String, pub owner: Option<String>, pub due: Option<String>, pub priority: Option<String>, pub timestamp: Option<String>, #[serde(skip_serializing_if = "String::is_empty")] pub evidence: String }
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(default)]
pub struct Quote { pub speaker: Option<String>, pub quote: String, pub timestamp: Option<String> }

/// A person in the voice library: what they sound like (averaged voice print) and how much it learned from.
#[derive(Serialize, Deserialize, Clone, Debug, Default)]
#[serde(rename_all = "camelCase")]
pub struct Voice { pub name: String, #[serde(skip)] pub print: Vec<f32>, pub meetings: i64, pub seconds: f64, pub updated_at: f64 }

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MindNode { pub label: String, #[serde(default)] pub children: Vec<MindNode> }
