use std::fmt;
use std::path::PathBuf;
use crate::request_log::{DEFAULT_CAPACITY, MAX_CAPACITY};
use crate::routes::{AllowedHosts, InvalidHost};

pub const DEFAULT_PORT: u16 = 3001;

/// Name of the environment variable that sets the port when `--port` is not given.
pub const PORT_VARIABLE: &str = "PORT";

/// The largest body a mock request may carry, in bytes, when nothing says otherwise.
pub const DEFAULT_BODY_LIMIT: u64 = 10 * 1024 * 1024;

/// Name of the environment variable that sets that limit when `--body-limit` is not given.
pub const BODY_LIMIT_VARIABLE: &str = "BODY_LIMIT";

/// Name of the environment variable that sets how many requests the log keeps when
/// `--request-log` is not given.
pub const REQUEST_LOG_VARIABLE: &str = "REQUEST_LOG";

/// Name of the environment variable that lists the host names of the dashboard when
/// `--allowed-hosts` is not given.
pub const ALLOWED_HOSTS_VARIABLE: &str = "ALLOWED_HOSTS";

/// Name of the environment variable that names the mocks file when `--mocks` is not given.
pub const MOCKS_VARIABLE: &str = "MOCKS";

/// Where the server keeps its data when neither `--data-dir` nor its variable says so,
/// relative to the working directory.
pub const DEFAULT_DATA_DIR: &str = "uploads";

/// Name of the environment variable that names the data directory when `--data-dir` is not given.
pub const DATA_DIR_VARIABLE: &str = "DATA_DIR";

/// Name of the environment variable that does what `--no-persist` does.
pub const NO_PERSIST_VARIABLE: &str = "NO_PERSIST";

pub const USAGE: &str = "\
Usage: mockiapi [--port <PORT>] [--body-limit <BYTES>] [--mocks <FILE>] [--data-dir <DIR>]
                [--no-persist] [--request-log <COUNT>] [--allowed-hosts <HOSTS>]

Options:
  -p, --port <PORT>         Port to listen on. Defaults to the PORT environment variable, then
                            3001.
      --body-limit <BYTES>  Largest body a mock request may carry, in bytes. A larger one gets
                            413. Defaults to the BODY_LIMIT environment variable, then
                            10485760 (10 MB).
  -m, --mocks <FILE>        Endpoints to register at startup: a mockiapi file in JSON or YAML,
                            or a Postman collection. Defaults to the MOCKS environment variable.
      --data-dir <DIR>      Directory the endpoints and their responses are kept in. Defaults to
                            the DATA_DIR environment variable, then uploads in the working
                            directory.
      --no-persist          Start empty and keep endpoints in memory only. The endpoints saved
                            by an earlier run are neither loaded nor changed. Also set by
                            NO_PERSIST=true.
      --request-log <COUNT> How many of the last requests to the mocks the dashboard can show,
                            up to 10000. 0 keeps none. Defaults to the REQUEST_LOG environment
                            variable, then 200.
      --allowed-hosts <HOSTS>
                            Domains the dashboard and the admin API may be used on, separated by
                            commas. localhost, IP addresses and names without a dot always work.
                            Defaults to the ALLOWED_HOSTS environment variable.
  -h, --help                Print this help.";

/// What the command line asked for.
#[derive(Debug, PartialEq, Eq)]
pub enum Command {
    Serve {
        port: u16,
        /// The file to register endpoints from before the server starts listening.
        mocks: Option<PathBuf>,
        /// The directory the endpoints file and the responses live in.
        data_dir: PathBuf,
        /// Whether endpoints are restored at startup and saved when they change.
        persist: bool,
        /// The largest body a mock request may carry, in bytes.
        body_limit: u64,
        /// How many of the last requests to the mocks are kept. Zero keeps none.
        request_log: usize,
        /// The domains the dashboard may be opened on.
        allowed_hosts: AllowedHosts,
    },
    Help,
}

/// What the environment says, for the options the command line left out.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Environment {
    pub port: Option<String>,
    pub body_limit: Option<String>,
    pub request_log: Option<String>,
    pub allowed_hosts: Option<String>,
    pub mocks: Option<String>,
    pub data_dir: Option<String>,
    pub no_persist: Option<String>,
}

impl Environment {
    pub fn read() -> Self {
        Self {
            port: std::env::var(PORT_VARIABLE).ok(),
            body_limit: std::env::var(BODY_LIMIT_VARIABLE).ok(),
            request_log: std::env::var(REQUEST_LOG_VARIABLE).ok(),
            allowed_hosts: std::env::var(ALLOWED_HOSTS_VARIABLE).ok(),
            mocks: std::env::var(MOCKS_VARIABLE).ok(),
            data_dir: std::env::var(DATA_DIR_VARIABLE).ok(),
            no_persist: std::env::var(NO_PERSIST_VARIABLE).ok(),
        }
    }
}

/// Why the server could not work out how to start.
#[derive(Debug, PartialEq, Eq)]
pub enum ConfigError {
    /// The value given for the port is not a number between 1 and 65535.
    InvalidPort(String),
    /// `--port` came last, with nothing after it.
    MissingPortValue,
    /// The value given for the body limit is not a whole number of bytes.
    InvalidBodyLimit(String),
    /// `--body-limit` came last, with nothing after it.
    MissingBodyLimitValue,
    /// The value given for the request log is not a number of requests it can keep.
    InvalidRequestLog(String),
    /// `--request-log` came last, with nothing after it.
    MissingRequestLogValue,
    /// A value given for the allowed hosts is not a host name.
    InvalidAllowedHost(String),
    /// `--allowed-hosts` came last, with nothing after it.
    MissingAllowedHostsValue,
    /// `--mocks` came last, with nothing after it.
    MissingMocksValue,
    /// `--data-dir` came last, with nothing after it.
    MissingDataDirValue,
    /// The value of the `NO_PERSIST` variable is neither a yes nor a no.
    InvalidNoPersist(String),
    UnknownArgument(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::InvalidPort(value) => {
                write!(formatter, "'{value}' is not a port: use a number between 1 and 65535")
            }
            ConfigError::MissingPortValue => write!(formatter, "--port needs a value, for example --port 8080"),
            ConfigError::InvalidBodyLimit(value) => {
                write!(formatter, "'{value}' is not a body limit: use a whole number of bytes, for example 1048576")
            }
            ConfigError::MissingBodyLimitValue => {
                write!(formatter, "--body-limit needs a number of bytes, for example --body-limit 1048576")
            }
            ConfigError::InvalidRequestLog(value) => {
                write!(formatter, "'{value}' is not a size for the request log: use a number from 0 to {MAX_CAPACITY}")
            }
            ConfigError::MissingRequestLogValue => {
                write!(formatter, "--request-log needs a number of requests, for example --request-log 500")
            }
            ConfigError::InvalidAllowedHost(value) => {
                write!(formatter, "'{value}' is not a host name: leave out the scheme and the port, for example mocks.example.com")
            }
            ConfigError::MissingAllowedHostsValue => {
                write!(formatter, "--allowed-hosts needs a host name, for example --allowed-hosts mocks.example.com")
            }
            ConfigError::MissingMocksValue => {
                write!(formatter, "--mocks needs a file, for example --mocks mocks.yaml")
            }
            ConfigError::MissingDataDirValue => {
                write!(formatter, "--data-dir needs a directory, for example --data-dir /var/lib/mockiapi")
            }
            ConfigError::InvalidNoPersist(value) => {
                write!(formatter, "'{value}' is not a value for {NO_PERSIST_VARIABLE}: use true or false")
            }
            ConfigError::UnknownArgument(argument) => write!(formatter, "unknown argument '{argument}'"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Reads the command line, without the program name, and the environment.
///
/// An argument wins over its variable, and an empty variable counts as not set.
pub fn parse(arguments: impl IntoIterator<Item = String>, environment: Environment) -> Result<Command, ConfigError> {
    let mut arguments = arguments.into_iter();
    let mut requested_port = None;
    let mut requested_body_limit = None;
    let mut requested_request_log = None;
    let mut requested_allowed_hosts = None;
    let mut requested_mocks = None;
    let mut requested_data_dir = None;
    let mut no_persist = false;

    while let Some(argument) = arguments.next() {
        match argument.as_str() {
            "-h" | "--help" => return Ok(Command::Help),
            "-p" | "--port" => {
                requested_port = Some(arguments.next().ok_or(ConfigError::MissingPortValue)?);
            }
            "--body-limit" => {
                requested_body_limit = Some(arguments.next().ok_or(ConfigError::MissingBodyLimitValue)?);
            }
            "--request-log" => {
                requested_request_log = Some(arguments.next().ok_or(ConfigError::MissingRequestLogValue)?);
            }
            "--allowed-hosts" => {
                requested_allowed_hosts = Some(arguments.next().ok_or(ConfigError::MissingAllowedHostsValue)?);
            }
            "-m" | "--mocks" => {
                requested_mocks = Some(arguments.next().ok_or(ConfigError::MissingMocksValue)?);
            }
            "--data-dir" => {
                requested_data_dir = Some(arguments.next().ok_or(ConfigError::MissingDataDirValue)?);
            }
            "--no-persist" => no_persist = true,
            other => {
                if let Some(value) = other.strip_prefix("--port=") {
                    requested_port = Some(value.to_string());
                } else if let Some(value) = other.strip_prefix("--body-limit=") {
                    requested_body_limit = Some(value.to_string());
                } else if let Some(value) = other.strip_prefix("--request-log=") {
                    requested_request_log = Some(value.to_string());
                } else if let Some(value) = other.strip_prefix("--allowed-hosts=") {
                    requested_allowed_hosts = Some(value.to_string());
                } else if let Some(value) = other.strip_prefix("--mocks=") {
                    requested_mocks = Some(value.to_string());
                } else if let Some(value) = other.strip_prefix("--data-dir=") {
                    requested_data_dir = Some(value.to_string());
                } else {
                    return Err(ConfigError::UnknownArgument(argument));
                }
            }
        }
    }

    let port = requested_port
        .or(environment.port.filter(|value| !value.trim().is_empty()))
        .map(|value| parse_port(&value))
        .transpose()?
        .unwrap_or(DEFAULT_PORT);
    let body_limit = requested_body_limit
        .or(environment.body_limit.filter(|value| !value.trim().is_empty()))
        .map(|value| parse_body_limit(&value))
        .transpose()?
        .unwrap_or(DEFAULT_BODY_LIMIT);
    let request_log = requested_request_log
        .or(environment.request_log.filter(|value| !value.trim().is_empty()))
        .map(|value| parse_request_log(&value))
        .transpose()?
        .unwrap_or(DEFAULT_CAPACITY);
    let allowed_hosts = requested_allowed_hosts
        .or(environment.allowed_hosts)
        .unwrap_or_default()
        .parse::<AllowedHosts>()
        .map_err(|InvalidHost(name)| ConfigError::InvalidAllowedHost(name))?;
    let mocks = requested_mocks
        .or(environment.mocks)
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from);
    let data_dir = requested_data_dir
        .or(environment.data_dir)
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_DATA_DIR));
    let persist = !(no_persist || parse_no_persist(environment.no_persist.as_deref().unwrap_or_default())?);

    Ok(Command::Serve { port, mocks, data_dir, persist, body_limit, request_log, allowed_hosts })
}

/// Reads the variable that stands for `--no-persist`. Empty counts as not set.
fn parse_no_persist(value: &str) -> Result<bool, ConfigError> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "yes" => Ok(true),
        "" | "0" | "false" | "no" => Ok(false),
        _ => Err(ConfigError::InvalidNoPersist(value.to_string())),
    }
}

/// Reads a number of bytes. Zero is a limit too: it refuses every request that has a body.
fn parse_body_limit(value: &str) -> Result<u64, ConfigError> {
    value
        .trim()
        .parse::<u64>()
        .map_err(|_| ConfigError::InvalidBodyLimit(value.to_string()))
}

/// Reads how many requests the log keeps. Zero is a size too: it turns the log off.
fn parse_request_log(value: &str) -> Result<usize, ConfigError> {
    value
        .trim()
        .parse::<usize>()
        .ok()
        .filter(|count| *count <= MAX_CAPACITY)
        .ok_or_else(|| ConfigError::InvalidRequestLog(value.to_string()))
}

fn parse_port(value: &str) -> Result<u16, ConfigError> {
    value
        .trim()
        .parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| ConfigError::InvalidPort(value.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parsed(arguments: &[&str], port_variable: Option<&str>) -> Result<Command, ConfigError> {
        parsed_with(arguments, port_variable, None)
    }

    fn parsed_with(
        arguments: &[&str],
        port_variable: Option<&str>,
        mocks_variable: Option<&str>,
    ) -> Result<Command, ConfigError> {
        let arguments = arguments
            .iter()
            .map(|argument| argument.to_string());
        let environment = Environment {
            port: port_variable.map(str::to_string),
            mocks: mocks_variable.map(str::to_string),
            ..Environment::default()
        };

        parse(arguments, environment)
    }

    /// The command line and the variables of the data directory and of `--no-persist`.
    fn parsed_for_data(
        arguments: &[&str],
        data_dir_variable: Option<&str>,
        no_persist_variable: Option<&str>,
    ) -> Result<Command, ConfigError> {
        let arguments = arguments
            .iter()
            .map(|argument| argument.to_string());
        let environment = Environment {
            data_dir: data_dir_variable.map(str::to_string),
            no_persist: no_persist_variable.map(str::to_string),
            ..Environment::default()
        };

        parse(arguments, environment)
    }

    fn serving(port: u16, mocks: Option<&str>, data_dir: &str, persist: bool) -> Result<Command, ConfigError> {
        Ok(Command::Serve {
            port,
            mocks: mocks.map(PathBuf::from),
            data_dir: PathBuf::from(data_dir),
            persist,
            body_limit: DEFAULT_BODY_LIMIT,
            request_log: DEFAULT_CAPACITY,
            allowed_hosts: AllowedHosts::default(),
        })
    }

    /// The command line and the variable of the body limit.
    fn parsed_for_body_limit(arguments: &[&str], body_limit_variable: Option<&str>) -> Result<Command, ConfigError> {
        let arguments = arguments
            .iter()
            .map(|argument| argument.to_string());
        let environment = Environment {
            body_limit: body_limit_variable.map(str::to_string),
            ..Environment::default()
        };

        parse(arguments, environment)
    }

    fn serve_up_to(body_limit: u64) -> Result<Command, ConfigError> {
        Ok(Command::Serve {
            port: DEFAULT_PORT,
            mocks: None,
            data_dir: PathBuf::from(DEFAULT_DATA_DIR),
            persist: true,
            body_limit,
            request_log: DEFAULT_CAPACITY,
            allowed_hosts: AllowedHosts::default(),
        })
    }

    fn serve(port: u16) -> Result<Command, ConfigError> {
        serving(port, None, DEFAULT_DATA_DIR, true)
    }

    fn serve_with_mocks(file: &str) -> Result<Command, ConfigError> {
        serving(DEFAULT_PORT, Some(file), DEFAULT_DATA_DIR, true)
    }

    fn serve_in(data_dir: &str) -> Result<Command, ConfigError> {
        serving(DEFAULT_PORT, None, data_dir, true)
    }

    fn serve_in_memory() -> Result<Command, ConfigError> {
        serving(DEFAULT_PORT, None, DEFAULT_DATA_DIR, false)
    }

    #[test]
    fn limits_a_body_to_ten_megabytes_when_nothing_is_given() {
        assert_eq!(DEFAULT_BODY_LIMIT, 10_485_760);
        assert_eq!(parsed_for_body_limit(&[], None), serve_up_to(DEFAULT_BODY_LIMIT));
        assert_eq!(parsed_for_body_limit(&[], Some("")), serve_up_to(DEFAULT_BODY_LIMIT));
        assert_eq!(parsed_for_body_limit(&[], Some("  ")), serve_up_to(DEFAULT_BODY_LIMIT));
    }

    #[test]
    fn reads_the_body_limit_from_the_argument_in_every_spelling() {
        assert_eq!(parsed_for_body_limit(&["--body-limit", "1024"], None), serve_up_to(1024));
        assert_eq!(parsed_for_body_limit(&["--body-limit=1024"], None), serve_up_to(1024));
        assert_eq!(parsed_for_body_limit(&["--body-limit", "0"], None), serve_up_to(0));
    }

    #[test]
    fn reads_the_body_limit_from_the_variable_and_the_argument_wins() {
        assert_eq!(parsed_for_body_limit(&[], Some("2048")), serve_up_to(2048));
        assert_eq!(parsed_for_body_limit(&["--body-limit", "1024"], Some("2048")), serve_up_to(1024));
        assert_eq!(parsed_for_body_limit(&["--body-limit", "1024"], Some("not a number")), serve_up_to(1024));
    }

    #[test]
    fn refuses_a_value_that_is_not_a_number_of_bytes() {
        for value in ["abc", "-1", "1.5", "10m", "10MB", ""] {
            assert_eq!(
                parsed_for_body_limit(&["--body-limit", value], None),
                Err(ConfigError::InvalidBodyLimit(value.to_string())),
                "{value}"
            );
        }

        assert_eq!(parsed_for_body_limit(&[], Some("10m")), Err(ConfigError::InvalidBodyLimit("10m".to_string())));
    }

    #[test]
    fn refuses_a_body_limit_argument_without_a_value() {
        assert_eq!(parsed_for_body_limit(&["--body-limit"], None), Err(ConfigError::MissingBodyLimitValue));
    }

    /// The command line and the variable of the request log.
    fn parsed_for_request_log(arguments: &[&str], request_log_variable: Option<&str>) -> Result<Command, ConfigError> {
        let arguments = arguments
            .iter()
            .map(|argument| argument.to_string());
        let environment = Environment {
            request_log: request_log_variable.map(str::to_string),
            ..Environment::default()
        };

        parse(arguments, environment)
    }

    fn serve_keeping(request_log: usize) -> Result<Command, ConfigError> {
        Ok(Command::Serve {
            port: DEFAULT_PORT,
            mocks: None,
            data_dir: PathBuf::from(DEFAULT_DATA_DIR),
            persist: true,
            body_limit: DEFAULT_BODY_LIMIT,
            request_log,
            allowed_hosts: AllowedHosts::default(),
        })
    }

    #[test]
    fn keeps_the_last_two_hundred_requests_when_nothing_is_given() {
        assert_eq!(DEFAULT_CAPACITY, 200);
        assert_eq!(parsed_for_request_log(&[], None), serve_keeping(DEFAULT_CAPACITY));
        assert_eq!(parsed_for_request_log(&[], Some("  ")), serve_keeping(DEFAULT_CAPACITY));
    }

    #[test]
    fn reads_the_request_log_size_from_the_argument_in_every_spelling() {
        assert_eq!(parsed_for_request_log(&["--request-log", "500"], None), serve_keeping(500));
        assert_eq!(parsed_for_request_log(&["--request-log=500"], None), serve_keeping(500));
        assert_eq!(parsed_for_request_log(&["--request-log", "0"], None), serve_keeping(0));
        assert_eq!(parsed_for_request_log(&["--request-log", "10000"], None), serve_keeping(MAX_CAPACITY));
    }

    #[test]
    fn reads_the_request_log_size_from_the_variable_and_the_argument_wins() {
        assert_eq!(parsed_for_request_log(&[], Some("50")), serve_keeping(50));
        assert_eq!(parsed_for_request_log(&["--request-log", "0"], Some("50")), serve_keeping(0));
        assert_eq!(parsed_for_request_log(&["--request-log", "10"], Some("many")), serve_keeping(10));
    }

    #[test]
    fn refuses_a_request_log_size_it_cannot_keep() {
        for value in ["abc", "-1", "1.5", "10001", ""] {
            assert_eq!(
                parsed_for_request_log(&["--request-log", value], None),
                Err(ConfigError::InvalidRequestLog(value.to_string())),
                "{value}"
            );
        }

        assert_eq!(parsed_for_request_log(&[], Some("many")), Err(ConfigError::InvalidRequestLog("many".to_string())));
        assert_eq!(parsed_for_request_log(&["--request-log"], None), Err(ConfigError::MissingRequestLogValue));
    }

    #[test]
    fn reads_the_data_directory_from_the_argument_in_every_spelling() {
        assert_eq!(parsed_for_data(&["--data-dir", "/var/mocks"], None, None), serve_in("/var/mocks"));
        assert_eq!(parsed_for_data(&["--data-dir=/var/mocks"], None, None), serve_in("/var/mocks"));
    }

    #[test]
    fn reads_the_data_directory_from_the_variable_and_the_argument_wins() {
        assert_eq!(parsed_for_data(&[], Some("/from/variable"), None), serve_in("/from/variable"));
        assert_eq!(
            parsed_for_data(&["--data-dir", "/from/argument"], Some("/from/variable"), None),
            serve_in("/from/argument")
        );
    }

    #[test]
    fn keeps_its_data_in_uploads_when_nothing_names_a_directory() {
        assert_eq!(parsed_for_data(&[], None, None), serve_in(DEFAULT_DATA_DIR));
        assert_eq!(parsed_for_data(&[], Some(""), None), serve_in(DEFAULT_DATA_DIR));
        assert_eq!(parsed_for_data(&[], Some("  "), None), serve_in(DEFAULT_DATA_DIR));
    }

    #[test]
    fn refuses_a_data_directory_argument_without_a_value() {
        assert_eq!(parsed_for_data(&["--data-dir"], None, None), Err(ConfigError::MissingDataDirValue));
    }

    #[test]
    fn variable_keeps_endpoints_in_memory_the_way_the_argument_does() {
        for value in ["1", "true", "TRUE", "yes", " true "] {
            assert_eq!(parsed_for_data(&[], None, Some(value)), serve_in_memory(), "{value}");
        }

        for value in ["", "0", "false", "no"] {
            assert_eq!(parsed_for_data(&[], None, Some(value)), serve_in(DEFAULT_DATA_DIR), "{value}");
        }

        assert_eq!(parsed_for_data(&["--no-persist"], None, Some("false")), serve_in_memory());
    }

    #[test]
    fn refuses_a_no_persist_variable_that_is_neither_yes_nor_no() {
        assert_eq!(
            parsed_for_data(&[], None, Some("maybe")),
            Err(ConfigError::InvalidNoPersist("maybe".to_string()))
        );
    }

    #[test]
    fn reads_the_mocks_file_from_the_argument_in_every_spelling() {
        assert_eq!(parsed(&["--mocks", "mocks.yaml"], None), serve_with_mocks("mocks.yaml"));
        assert_eq!(parsed(&["--mocks=mocks.yaml"], None), serve_with_mocks("mocks.yaml"));
        assert_eq!(parsed(&["-m", "mocks.yaml"], None), serve_with_mocks("mocks.yaml"));
    }

    #[test]
    fn reads_the_mocks_file_from_the_variable_and_the_argument_wins() {
        assert_eq!(parsed_with(&[], None, Some("from-variable.json")), serve_with_mocks("from-variable.json"));
        assert_eq!(parsed_with(&[], None, Some("")), serve(DEFAULT_PORT));
        assert_eq!(
            parsed_with(&["--mocks", "from-argument.json"], None, Some("from-variable.json")),
            serve_with_mocks("from-argument.json")
        );
    }

    #[test]
    fn reads_the_port_and_the_mocks_file_together() {
        assert_eq!(
            parsed(&["--port", "8080", "--mocks", "mocks.yaml"], None),
            serving(8080, Some("mocks.yaml"), DEFAULT_DATA_DIR, true)
        );
    }

    #[test]
    fn refuses_a_mocks_argument_without_a_value() {
        assert_eq!(parsed(&["--mocks"], None), Err(ConfigError::MissingMocksValue));
    }

    #[test]
    fn endpoints_are_kept_unless_the_command_line_says_otherwise() {
        assert_eq!(parsed(&["--no-persist"], None), serve_in_memory());
        assert_eq!(parsed(&["--port", "8080", "--no-persist"], None), serving(8080, None, DEFAULT_DATA_DIR, false));
    }

    #[test]
    fn serves_on_the_default_port_when_nothing_is_given() {
        assert_eq!(parsed(&[], None), serve(DEFAULT_PORT));
        assert_eq!(parsed(&[], Some("")), serve(DEFAULT_PORT));
    }

    #[test]
    fn reads_the_port_from_the_argument_in_every_spelling() {
        assert_eq!(parsed(&["--port", "8080"], None), serve(8080));
        assert_eq!(parsed(&["--port=8080"], None), serve(8080));
        assert_eq!(parsed(&["-p", "8080"], None), serve(8080));
    }

    #[test]
    fn reads_the_port_from_the_variable() {
        assert_eq!(parsed(&[], Some("9000")), serve(9000));
    }

    #[test]
    fn argument_wins_over_the_variable() {
        assert_eq!(parsed(&["--port", "8080"], Some("9000")), serve(8080));
        assert_eq!(parsed(&["--port", "8080"], Some("not a port")), serve(8080));
    }

    #[test]
    fn refuses_a_value_that_is_not_a_port() {
        for value in ["abc", "0", "70000", "-1", ""] {
            assert_eq!(parsed(&["--port", value], None), Err(ConfigError::InvalidPort(value.to_string())));
        }

        assert_eq!(parsed(&[], Some("abc")), Err(ConfigError::InvalidPort("abc".to_string())));
    }

    #[test]
    fn refuses_a_port_argument_without_a_value() {
        assert_eq!(parsed(&["--port"], None), Err(ConfigError::MissingPortValue));
    }

    #[test]
    fn refuses_an_argument_it_does_not_know() {
        assert_eq!(parsed(&["--verbose"], None), Err(ConfigError::UnknownArgument("--verbose".to_string())));
    }

    #[test]
    fn help_is_answered_before_anything_else_is_checked() {
        assert_eq!(parsed(&["--help"], Some("abc")), Ok(Command::Help));
        assert_eq!(parsed(&["-h"], None), Ok(Command::Help));
    }

    fn allowed_hosts(arguments: &[&str], variable: Option<&str>) -> Result<AllowedHosts, ConfigError> {
        let arguments = arguments
            .iter()
            .map(|argument| argument.to_string());
        let environment = Environment { allowed_hosts: variable.map(str::to_string), ..Environment::default() };

        match parse(arguments, environment)? {
            Command::Serve { allowed_hosts, .. } => Ok(allowed_hosts),
            Command::Help => panic!("help was not asked for"),
        }
    }

    #[test]
    fn reads_the_allowed_hosts_from_the_argument_and_the_variable() {
        let expected = Ok("mocks.example.com".parse().unwrap());

        assert_eq!(allowed_hosts(&[], None), Ok(AllowedHosts::default()));
        assert_eq!(allowed_hosts(&["--allowed-hosts", "mocks.example.com"], None), expected);
        assert_eq!(allowed_hosts(&["--allowed-hosts=mocks.example.com"], Some("other.test")), expected);
        assert_eq!(allowed_hosts(&[], Some("mocks.example.com")), expected);
    }

    #[test]
    fn refuses_allowed_hosts_that_are_not_host_names() {
        let refused = Err(ConfigError::InvalidAllowedHost("http://example.com".to_string()));

        assert_eq!(allowed_hosts(&["--allowed-hosts", "http://example.com"], None), refused);
        assert_eq!(allowed_hosts(&["--allowed-hosts"], None), Err(ConfigError::MissingAllowedHostsValue));
    }
}
