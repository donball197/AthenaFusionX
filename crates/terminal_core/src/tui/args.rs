use std::path::PathBuf;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TuiConfig {
    pub cwd: Option<PathBuf>,
    pub api_url: Option<String>,
    pub shell: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TuiArgResult {
    Help,
    Version,
    Run(TuiConfig),
}

pub fn print_tui_help() {
    println!("nexus-tui — AthenaFusionX Operational Terminal");
    println!("Usage: nexus-tui [--cwd DIR] [--api-url URL] [--shell PATH]");
}

pub fn parse_tui_args<I, S>(args: I) -> TuiArgResult
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut cfg = TuiConfig::default();
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_ref() {
            "--help" | "-h" => return TuiArgResult::Help,
            "--version" | "-V" => return TuiArgResult::Version,
            "--cwd" => {
                if let Some(v) = iter.next() {
                    cfg.cwd = Some(PathBuf::from(v.as_ref()));
                }
            }
            "--api-url" => {
                if let Some(v) = iter.next() {
                    cfg.api_url = Some(v.as_ref().to_string());
                }
            }
            "--shell" => {
                if let Some(v) = iter.next() {
                    cfg.shell = Some(v.as_ref().to_string());
                }
            }
            _ => {}
        }
    }
    TuiArgResult::Run(cfg)
}

#[cfg(test)]
mod tui_arg_tests {
    use super::{parse_tui_args, TuiArgResult, TuiConfig};
    use std::path::PathBuf;

    #[test]
    fn parses_tui_flags_consistently() {
        let args =
            ["--cwd", "/tmp/w", "--api-url", "http://127.0.0.1:3000", "--shell", "/bin/bash"];
        assert_eq!(
            parse_tui_args(args),
            TuiArgResult::Run(TuiConfig {
                cwd: Some(PathBuf::from("/tmp/w")),
                api_url: Some("http://127.0.0.1:3000".into()),
                shell: Some("/bin/bash".into()),
            })
        );
        assert_eq!(parse_tui_args(["--help"]), TuiArgResult::Help);
        assert_eq!(parse_tui_args(["-V"]), TuiArgResult::Version);
    }
}

