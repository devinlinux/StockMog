use serde::Deserialize;

#[derive(Deserialize, Clone, Debug)]
#[serde(default)]
pub struct Config {
    pub cash: f64,
    pub latency_ms: f64,
    pub slippage_bp: f64,
    pub half_spread_bp: f64,
    pub model_command: String,
    pub socket: String,
    pub record_dir: String,
    pub account_file: String,
    pub replay_speed: f64,
}

impl Default for Config {
    fn default() -> Config {
        Self {
            cash: 10000.0,
            latency_ms: 250.0,
            slippage_bp: 0.5,
            half_spread_bp: 9.3,
            model_command: ".venv/bin/python -m ultrathink.serve".into(),
            socket: "data/firmamentum.sock".into(),
            record_dir: "data/recordings".into(),
            account_file: "data/account.json".into(),
            replay_speed: 0.0,
        }
    }
}

impl Config {
    pub fn load() -> anyhow::Result<Config> {
        match std::fs::read_to_string("firmamentum/firmamentum.toml") {
            Ok(config) => Ok(toml::from_str(&config)?),
            Err(_) => Ok(Self::default()),
        }
    }
}
