use crate::data::db;
use ::db::Timestamp;
use ::db::ent::{
    AuditId, OutboxExportFilter, OutboxRepublishFilter, OutboxRepublishSelection, OutboxStatus,
    OutboxTimeWindow,
};
use clap::{ArgGroup, Args, Subcommand, ValueEnum};
use std::{
    fs::File,
    io::{self, BufRead, BufReader, BufWriter, Write},
    path::PathBuf,
};

const EXPORT_PAGE_SIZE: i64 = 1000;

#[derive(Debug, Args)]
pub struct AuditArgs {
    #[command(subcommand)]
    command: AuditCommand,
}

#[derive(Debug, Subcommand)]
enum AuditCommand {
    /// Queue previously sent events again (cluster profile only).
    Republish(RepublishArgs),
    /// Export one event ID per line, in sequence order.
    ExportIds(ExportArgs),
}

#[derive(Debug, Clone, Copy, ValueEnum)]
enum DeliveryStatus {
    Pending,
    Published,
    Archived,
    #[value(name = "dead_lettered")]
    DeadLettered,
}

impl From<DeliveryStatus> for OutboxStatus {
    fn from(value: DeliveryStatus) -> Self {
        match value {
            DeliveryStatus::Pending => Self::Pending,
            DeliveryStatus::Published => Self::Published,
            DeliveryStatus::Archived => Self::Archived,
            DeliveryStatus::DeadLettered => Self::DeadLettered,
        }
    }
}

#[derive(Debug, Args)]
#[command(group(ArgGroup::new("selection").required(true).multiple(true)
    .args(["published_since", "published_until", "event_id", "ids_file"])))]
struct RepublishArgs {
    /// Inclusive publication time, RFC 3339.
    #[arg(long, value_parser = parse_timestamp, conflicts_with_all = ["event_id", "ids_file"])]
    published_since: Option<Timestamp>,
    /// Exclusive publication time, RFC 3339.
    #[arg(long, value_parser = parse_timestamp, conflicts_with_all = ["event_id", "ids_file"])]
    published_until: Option<Timestamp>,
    /// Event ID to queue again; repeat to select several events.
    #[arg(long)]
    event_id: Vec<AuditId>,
    /// Text file with one event ID per line.
    #[arg(long)]
    ids_file: Option<PathBuf>,
    /// Repeat to select states. Default: published for a window, all sent states for IDs.
    /// Pending events are always excluded.
    #[arg(long, value_enum)]
    status: Vec<DeliveryStatus>,
    /// Count matching events by state without changing the database.
    #[arg(long)]
    dry_run: bool,
}

impl RepublishArgs {
    fn filter(self) -> io::Result<OutboxRepublishFilter> {
        let selection = if self.published_since.is_some() || self.published_until.is_some() {
            OutboxRepublishSelection::PublishedWindow(
                OutboxTimeWindow::new(self.published_since, self.published_until)
                    .map_err(invalid_input)?,
            )
        } else {
            let mut ids = self.event_id;
            if let Some(path) = self.ids_file {
                for (line, value) in BufReader::new(File::open(&path)?).lines().enumerate() {
                    let value = value?;
                    let value = value.trim();
                    if value.is_empty() {
                        continue;
                    }
                    ids.push(AuditId::parse(value).map_err(|error| {
                        invalid_input(format!("{}:{}: {error}", path.display(), line + 1))
                    })?);
                }
            }
            ids.sort_unstable();
            ids.dedup();
            OutboxRepublishSelection::EventIds(ids)
        };
        OutboxRepublishFilter::new(selection, self.status.into_iter().map(Into::into).collect())
            .map_err(invalid_input)
    }
}

#[derive(Debug, Args)]
struct ExportArgs {
    /// Inclusive creation time, RFC 3339.
    #[arg(long, value_parser = parse_timestamp)]
    created_since: Option<Timestamp>,
    /// Exclusive creation time, RFC 3339.
    #[arg(long, value_parser = parse_timestamp)]
    created_until: Option<Timestamp>,
    /// Repeat to select states. Default: published and archived.
    #[arg(long, value_enum)]
    status: Vec<DeliveryStatus>,
    #[arg(long)]
    output: Option<PathBuf>,
}

pub async fn run(args: AuditArgs) -> io::Result<()> {
    crate::srv::profile::validate_runtime_profile()?;
    match args.command {
        AuditCommand::Republish(args) => republish(args).await,
        AuditCommand::ExportIds(args) => {
            let filter = OutboxExportFilter::new(
                OutboxTimeWindow::new(args.created_since, args.created_until)
                    .map_err(invalid_input)?,
                args.status.into_iter().map(Into::into).collect(),
            );
            db::init().await.map_err(io::Error::other)?;
            match args.output {
                Some(path) => export_ids(&filter, &mut BufWriter::new(File::create(path)?)).await,
                None => export_ids(&filter, &mut io::stdout().lock()).await,
            }
        }
    }
}

async fn republish(args: RepublishArgs) -> io::Result<()> {
    let dry_run = args.dry_run;
    let filter = args.filter()?;
    republish_selected(filter, dry_run).await
}

#[cfg(feature = "postgres")]
async fn republish_selected(filter: OutboxRepublishFilter, dry_run: bool) -> io::Result<()> {
    db::init().await.map_err(io::Error::other)?;
    let counts = db::service()
        .republish_outbox_events(&filter, dry_run)
        .await
        .map_err(io::Error::other)?;
    let mut output = io::stdout().lock();
    serde_json::to_writer(&mut output, &counts)?;
    writeln!(output)?;
    output.flush()
}

#[cfg(feature = "sqlite")]
async fn republish_selected(_filter: OutboxRepublishFilter, _dry_run: bool) -> io::Result<()> {
    Err(invalid_input(
        "audit republish requires the cluster profile; edge has no audit relay",
    ))
}

async fn export_ids(filter: &OutboxExportFilter, output: &mut impl Write) -> io::Result<()> {
    let mut after_seq = 0;
    loop {
        let page = db::service()
            .export_outbox_ids(filter, after_seq, EXPORT_PAGE_SIZE)
            .await
            .map_err(io::Error::other)?;
        if page.is_empty() {
            return output.flush();
        }
        for (seq, event_id) in page {
            writeln!(output, "{event_id}")?;
            after_seq = seq;
        }
        // Surface a closed pipe or full output file before reading another page.
        output.flush()?;
    }
}

fn invalid_input(error: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, error)
}

fn parse_timestamp(value: &str) -> Result<Timestamp, String> {
    // RFC 3339 §5.6: require its full date/time and offset shape before using
    // Jiff, whose ISO 8601 parser also accepts extensions such as zone annotations.
    let bytes = value.as_bytes();
    let valid_prefix = bytes.len() >= 20
        && bytes[..19]
            .iter()
            .enumerate()
            .all(|(index, byte)| match index {
                4 | 7 => *byte == b'-',
                10 => matches!(byte, b'T' | b't'),
                13 | 16 => *byte == b':',
                _ => byte.is_ascii_digit(),
            });
    if valid_prefix {
        let mut suffix = &bytes[19..];
        if suffix.first() == Some(&b'.') {
            let digits = suffix[1..]
                .iter()
                .take_while(|byte| byte.is_ascii_digit())
                .count();
            if digits == 0 {
                return Err("expected a date in RFC 3339 format".into());
            }
            suffix = &suffix[digits + 1..];
        }
        let valid_offset = matches!(suffix, [b'Z' | b'z'])
            || (suffix.len() == 6
                && matches!(suffix[0], b'+' | b'-')
                && suffix[3] == b':'
                && [1, 2, 4, 5]
                    .into_iter()
                    .all(|index| suffix[index].is_ascii_digit()));
        if valid_offset {
            return value
                .parse()
                .map_err(|error| format!("invalid RFC 3339 date: {error}"));
        }
    }
    Err("expected a date in RFC 3339 format".into())
}

#[cfg(test)]
mod tests;
