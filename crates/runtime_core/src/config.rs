use std::env;

#[derive(Clone, Debug)]
pub struct NexusConfig {
    pub heavy_model: String,
    pub light_model: String,
    pub light_cascade: Vec<String>,
    pub heavy_cascade: Vec<String>,
}

impl NexusConfig {
    pub fn from_env() -> Self {
        let light_cascade_str = env::var("NEXUS_LIGHT_CASCADE").unwrap_or_default();
        let heavy_cascade_str = env::var("NEXUS_HEAVY_CASCADE").unwrap_or_default();

        let light_cascade: Vec<String> = light_cascade_str
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let heavy_cascade: Vec<String> = heavy_cascade_str
            .split(',')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();

        let heavy_model = env::var("NEXUS_HEAVY_MODEL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| heavy_cascade.first().cloned().unwrap_or_default());
        let light_model = env::var("NEXUS_LIGHT_MODEL")
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| light_cascade.first().cloned().unwrap_or_default());

        Self { heavy_model, light_model, light_cascade, heavy_cascade }
    }
}
