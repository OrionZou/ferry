use crate::schema;

#[derive(cynic::Enum, Clone, Debug, PartialEq)]
pub enum AgentHarness {
    Oz,
    ClaudeCode,
    Gemini,
    Codex,
    #[cynic(fallback)]
    Other(String),
}
