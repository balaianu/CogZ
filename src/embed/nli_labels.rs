//! NLI label index mapping — detected from config.json at load time.

/// Label index mapping for NLI models. Most DeBERTa-v3 NLI models use
/// 0=contradiction, 1=entailment, 2=neutral, but some use different
/// orderings. This is detected from config.json at load time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LabelMap {
    pub(crate) contradiction: usize,
    pub(crate) entailment: usize,
    pub(crate) neutral: usize,
}

impl LabelMap {
    /// Standard DeBERTa-v3 NLI mapping: 0=contradiction, 1=entailment, 2=neutral.
    pub(crate) const DEFAULT: Self = Self {
        contradiction: 0,
        entailment: 1,
        neutral: 2,
    };

    /// Parse id2label from a config.json JSON object.
    /// Expects {"id2label": {"0": "contradiction", "1": "entailment", ...}}.
    pub(crate) fn from_config_json(json: &str) -> Option<Self> {
        let val: serde_json::Value = serde_json::from_str(json).ok()?;
        let id2label = val.get("id2label")?;
        let mut map = Self::DEFAULT;
        for (idx_str, label_val) in id2label.as_object()?.iter() {
            let idx: usize = idx_str.parse().ok()?;
            let label = label_val.as_str()?.to_lowercase();
            if label.contains("contradiction") || label == "contradiction" {
                map.contradiction = idx;
            } else if label.contains("entailment") || label == "entailment" {
                map.entailment = idx;
            } else if label.contains("neutral") || label == "neutral" {
                map.neutral = idx;
            }
        }
        Some(map)
    }
}
