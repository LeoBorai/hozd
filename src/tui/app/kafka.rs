//! The Kafka mode of the editor: its state, discovery and producing.

use crossterm::event::{KeyCode, KeyEvent};
use ratatui_textarea::TextArea;
use tokio_util::sync::CancellationToken;

use crate::client::kafka::{Encoder, ProduceEvent, RdKafka, redact_url};
use crate::client::{
    ClusterInfo, Header, KafkaOutcome, KafkaRequest, Kind, Request, SharedKafka, ValueFormat,
};
use crate::config::KafkaConfig;
use crate::history::Outcome;
use crate::tui::complete;
use crate::tui::log::Level;

use super::{App, Focus, Msg, Picker, PickerItem, PickerTag, RequestTab, record_done, single_line};

const DEFAULT_BROKERS: &str = "localhost:9092";

/// Which format the value box encodes with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FormatMode {
    #[default]
    Text,
    Json,
    AvroFile,
    AvroRegistry,
}

impl FormatMode {
    fn next(self) -> Self {
        match self {
            FormatMode::Text => FormatMode::Json,
            FormatMode::Json => FormatMode::AvroFile,
            FormatMode::AvroFile => FormatMode::AvroRegistry,
            FormatMode::AvroRegistry => FormatMode::Text,
        }
    }
}

/// The Kafka-only part of a [`RequestView`](super::RequestView).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct KafkaView {
    pub topic: String,
    pub partition: Option<i32>,
    pub key: String,
    pub format: ValueFormat,
    pub human_readable: bool,
}

impl KafkaView {
    pub(super) fn of(request: &KafkaRequest) -> Self {
        Self {
            topic: request.topic.clone(),
            partition: request.partition,
            key: request.key.clone().unwrap_or_default(),
            format: request.format.clone(),
            human_readable: request.human_readable,
        }
    }
}

/// Results of background Kafka work.
#[derive(Debug)]
pub enum KafkaMsg {
    Event(ProduceEvent),
    /// Topics of the cluster at `(brokers, insecure)`.
    Discovered((String, bool), Result<ClusterInfo, String>),
    /// The skeleton of the value for the schema of `(format, topic)`.
    Schema((ValueFormat, String), Result<String, String>),
    /// Subjects of the registry at the URL. `probe` is set when the registry was only checked
    /// for the topic's schema, because the format is not Avro (registry) yet.
    Subjects {
        url: String,
        probe: bool,
        result: Result<Vec<String>, String>,
    },
    /// The id and subject a schema was registered as.
    Registered(Result<(u32, String), String>),
}

pub struct KafkaEditor {
    pub topic: TextArea<'static>,
    pub key: TextArea<'static>,
    /// `None` is auto.
    pub partition: Option<i32>,
    pub mode: FormatMode,
    pub avro_path: TextArea<'static>,
    pub registry: TextArea<'static>,
    /// `None` is `<topic>-value`.
    pub subject: Option<String>,
    /// Whether the Avro writer serializes the value human readable.
    pub human_readable: bool,
    /// The last discovery, with the `(brokers, insecure)` it was for.
    cluster: Option<((String, bool), ClusterInfo)>,
    /// The subjects last listed, with the registry URL they came from.
    subjects: Option<(String, Vec<String>)>,
    /// Whether the open picker lists subjects rather than topics.
    pub(super) picking_subject: bool,
    pub(super) client: SharedKafka,
    encoder: Encoder,
    config: KafkaConfig,
}

impl KafkaEditor {
    pub(super) fn new(client: SharedKafka, config: KafkaConfig) -> Self {
        Self {
            topic: single_line(""),
            key: TextArea::default(),
            partition: None,
            mode: FormatMode::default(),
            avro_path: single_line(""),
            registry: single_line(config.registry.as_deref().unwrap_or_default()),
            subject: None,
            human_readable: false,
            cluster: None,
            subjects: None,
            picking_subject: false,
            client,
            encoder: Encoder::new(),
            config,
        }
    }
}

impl Default for KafkaEditor {
    fn default() -> Self {
        Self::new(std::sync::Arc::new(RdKafka::new()), KafkaConfig::default())
    }
}

impl App {
    /// Replaces the Kafka client and sets the `[kafka]` defaults.
    pub fn with_kafka(mut self, client: SharedKafka, config: KafkaConfig) -> Self {
        self.kafka = KafkaEditor::new(client, config);
        self
    }

    /// Whether the open picker lists registry subjects.
    pub fn kafka_picks_subject(&self) -> bool {
        self.kafka.picking_subject
    }

    pub(super) fn reset_kafka(&mut self) {
        let fresh = KafkaEditor::new(self.kafka.client.clone(), self.kafka.config.clone());
        let old = std::mem::replace(&mut self.kafka, fresh);
        // what was discovered stays valid for a new request
        self.kafka.cluster = old.cluster;
        self.kafka.subjects = old.subjects;
        if self.kind == Kind::Kafka {
            self.prefill_brokers();
        }
    }

    pub(super) fn prefill_brokers(&mut self) {
        if self.url_text().trim().is_empty() {
            let brokers = self.kafka.config.brokers.as_deref();
            self.url = single_line(brokers.unwrap_or(DEFAULT_BROKERS));
        }
    }

    pub fn topic_text(&self) -> String {
        self.kafka.topic.lines().join("").trim().to_owned()
    }

    pub fn key_text(&self) -> String {
        self.kafka.key.lines().join("\n")
    }

    fn value_format(&self) -> ValueFormat {
        match self.kafka.mode {
            FormatMode::Text => ValueFormat::Text,
            FormatMode::Json => ValueFormat::Json,
            FormatMode::AvroFile => {
                ValueFormat::AvroFile(self.kafka.avro_path.lines().join("").trim().into())
            }
            FormatMode::AvroRegistry => ValueFormat::AvroRegistry {
                url: self.kafka.registry.lines().join("").trim().to_owned(),
                subject: self.kafka.subject.clone(),
            },
        }
    }

    fn build_kafka_request(&self, headers: Vec<Header>) -> KafkaRequest {
        let (key, value) = (self.key_text(), self.body_text());
        KafkaRequest {
            brokers: self.url_text().trim().to_owned(),
            topic: self.topic_text(),
            partition: self.kafka.partition,
            key: (!key.is_empty()).then_some(key),
            headers,
            value: (!value.is_empty()).then_some(value),
            format: self.value_format(),
            insecure: self.insecure,
            human_readable: self.kafka.human_readable,
        }
    }

    /// The Kafka request as edited; header lines that are not `Name: value` are skipped.
    pub fn editor_kafka_request(&self) -> KafkaRequest {
        self.build_kafka_request(self.headers.parse_lenient())
    }

    pub(super) fn load_kafka_request(&mut self, request: &KafkaRequest) {
        self.set_kind(Kind::Kafka);
        let lines = |text: Option<&str>| {
            text.map(|t| TextArea::new(t.lines().map(str::to_owned).collect()))
                .unwrap_or_default()
        };
        self.url = single_line(&request.brokers);
        self.body = lines(request.value.as_deref());
        self.headers = crate::tui::headers::HeaderEditor::from_headers(&request.headers);
        self.insecure = request.insecure;
        let kafka = &mut self.kafka;
        kafka.topic = single_line(&request.topic);
        kafka.key = lines(request.key.as_deref());
        kafka.partition = request.partition;
        kafka.subject = None;
        kafka.human_readable = request.human_readable;
        kafka.mode = match &request.format {
            ValueFormat::Text => FormatMode::Text,
            ValueFormat::Json => FormatMode::Json,
            ValueFormat::AvroFile(path) => {
                kafka.avro_path = single_line(&path.to_string_lossy());
                FormatMode::AvroFile
            }
            ValueFormat::AvroRegistry { url, subject } => {
                kafka.registry = single_line(url);
                kafka.subject = subject.clone();
                FormatMode::AvroRegistry
            }
        };
    }

    /// `request` as it goes out: `$name` replaced where the switches are on, and `~` expanded.
    fn resolved_kafka(&self, request: &KafkaRequest) -> KafkaRequest {
        let mut sent = request.clone();
        sent.headers = self.with_header_vars(&request.headers);
        if self.vars_body {
            let json = request.format != ValueFormat::Text;
            sent.key = sent.key.map(|k| self.vars.substitute(&k, false));
            sent.value = sent.value.map(|v| self.vars.substitute(&v, json));
        }
        sent.format = self.resolved_format(&request.format);
        sent
    }

    fn resolved_format(&self, format: &ValueFormat) -> ValueFormat {
        match format {
            ValueFormat::AvroFile(path) => {
                ValueFormat::AvroFile(complete::expand_home(&path.to_string_lossy()))
            }
            ValueFormat::AvroRegistry { url, subject } => ValueFormat::AvroRegistry {
                url: self.vars.substitute(url, false),
                subject: subject.clone(),
            },
            other => other.clone(),
        }
    }

    pub(super) fn send_kafka(&mut self) {
        self.register_literals();
        let request = match self.headers.parse() {
            Ok(headers) => self.build_kafka_request(headers),
            Err(message) => {
                self.status = Some(message);
                self.request_tab = RequestTab::Headers;
                self.set_focus(Focus::Headers);
                return;
            }
        };
        if request.brokers.is_empty() {
            self.status = Some("enter the bootstrap brokers first, e.g. localhost:9092".into());
            return;
        }
        if request.topic.is_empty() {
            self.status = Some("enter a topic first (Ctrl+L, then Ctrl+P, lists topics)".into());
            self.set_focus(Focus::Method);
            return;
        }

        let sent = self.resolved_kafka(&request);
        self.sending = true;
        self.status = None;
        self.log.push(
            Level::Info,
            format!("-> Kafka {} {}", request.brokers, request.topic),
        );
        // the deliveries of earlier sends stay on screen; the new one is added under them
        let deliveries = match self.live.take() {
            Some(Outcome::Kafka(previous)) => previous.deliveries,
            _ => Vec::new(),
        };
        self.live = Some(Outcome::Kafka(KafkaOutcome {
            deliveries,
            ..Default::default()
        }));

        let cancel = CancellationToken::new();
        self.cancel = Some(cancel.clone());
        let (client, encoder) = (self.kafka.client.clone(), self.kafka.encoder.clone());
        let (store, tx) = (self.store.clone(), self.tx.clone());
        tokio::spawn(async move {
            let encoded = tokio::select! {
                biased;
                _ = cancel.cancelled() => Err("cancelled by the user".to_owned()),
                encoded = encoder.encode(&sent) => encoded.map_err(|e| e.to_string()),
            };
            let outcome = match encoded {
                Err(message) => KafkaOutcome::failed(message),
                Ok(record) => {
                    let mut produce = client.produce(sent, record);
                    let canceller = produce.canceller();
                    let token = cancel.clone();
                    let watcher = tokio::spawn(async move {
                        token.cancelled().await;
                        canceller.cancel();
                    });
                    let mut last = None;
                    while let Some(event) = produce.events.recv().await {
                        match event {
                            ProduceEvent::Done(outcome) => last = Some(outcome),
                            log => {
                                let _ = tx.send(Msg::Kafka(KafkaMsg::Event(log)));
                            }
                        }
                    }
                    watcher.abort();
                    last.unwrap_or_else(|| {
                        KafkaOutcome::failed("the produce ended without a result")
                    })
                }
            };
            let done = KafkaMsg::Event(ProduceEvent::Done(outcome.clone()));
            let _ = tx.send(Msg::Kafka(done));
            if let Err(e) = store
                .record(&Request::Kafka(request), &Outcome::Kafka(outcome))
                .await
            {
                let _ = tx.send(Msg::Failed(format!("could not save history: {e}")));
            }
            record_done(&store, &tx).await;
        });
    }

    pub(super) fn apply_kafka(&mut self, msg: KafkaMsg) {
        match msg {
            KafkaMsg::Event(ProduceEvent::Log(line)) => self.log.push(Level::Detail, line),
            KafkaMsg::Event(ProduceEvent::Done(outcome)) => {
                self.log_outcome(&Outcome::Kafka(outcome.clone()));
                self.sending = false;
                self.cancel = None;
                let mut shown = match self.live.take() {
                    Some(Outcome::Kafka(live)) => live,
                    _ => KafkaOutcome::default(),
                };
                shown.deliveries.extend(outcome.deliveries);
                shown.error = outcome.error;
                shown.elapsed = outcome.elapsed;
                // newest is last: keep it in view
                self.scroll = (shown.deliveries.len() as u16 * 2).saturating_sub(8);
                self.live = Some(Outcome::Kafka(shown));
            }
            KafkaMsg::Discovered(key, result) => {
                self.schema_loading = false;
                match result {
                    Ok(cluster) => {
                        let n = cluster.topics.len();
                        let found = format!("found {n} topic{}", if n == 1 { "" } else { "s" });
                        self.log.push(Level::Info, found.clone());
                        self.notice = Some(found);
                        self.kafka.cluster = Some((key, cluster));
                    }
                    Err(message) => {
                        self.log.push(Level::Error, message.clone());
                        self.status = Some(message);
                    }
                }
            }
            KafkaMsg::Schema(key, result) => match result {
                Ok(skeleton) => {
                    let current = (
                        self.resolved_format(&self.value_format()),
                        self.topic_text(),
                    );
                    self.log.push(Level::Info, "Avro schema loaded");
                    if current == key && self.body_text().trim().is_empty() {
                        self.body = TextArea::new(skeleton.lines().map(str::to_owned).collect());
                    }
                }
                Err(message) => {
                    self.log.push(Level::Error, message.clone());
                    self.status = Some(message);
                }
            },
            KafkaMsg::Subjects { url, probe, result } => match result {
                Ok(subjects) => {
                    let topic = self.topic_text();
                    let wanted = format!("{topic}-value");
                    let has_wanted = subjects.contains(&wanted);
                    if probe {
                        let n = subjects.len();
                        self.log.push(
                            Level::Info,
                            format!("registry has {n} subject{}", if n == 1 { "" } else { "s" }),
                        );
                        // the registry knows the topic's schema: use it, as reflection would
                        if has_wanted
                            && !topic.is_empty()
                            && matches!(self.kafka.mode, FormatMode::Text | FormatMode::Json)
                        {
                            self.kafka.mode = FormatMode::AvroRegistry;
                            self.kafka.subject = None;
                            self.notice =
                                Some(format!("found schema \"{wanted}\" in the registry"));
                            self.load_kafka_schema();
                        }
                    } else if !topic.is_empty() && self.kafka.subject.is_none() && !has_wanted {
                        let message = format!(
                            "the registry has no subject \"{wanted}\"; pick one with Ctrl+P in the Format box"
                        );
                        self.log.push(Level::Error, message.clone());
                        self.status = Some(message);
                    }
                    self.kafka.subjects = Some((url, subjects));
                }
                Err(message) => {
                    self.log.push(Level::Error, message.clone());
                    // a registry nobody asked about is not worth an error on screen
                    if !probe {
                        self.status = Some(message);
                    }
                }
            },
            KafkaMsg::Registered(result) => {
                self.schema_loading = false;
                match result {
                    Ok((id, subject)) => {
                        let done = format!("registered schema {id} as {subject}");
                        self.log.push(Level::Info, done.clone());
                        self.notice = Some(done);
                        self.kafka.mode = FormatMode::AvroRegistry;
                        self.kafka.subject =
                            (subject != format!("{}-value", self.topic_text())).then_some(subject);
                        self.kafka.subjects = None;
                    }
                    Err(message) => {
                        self.log.push(Level::Error, message.clone());
                        self.status = Some(message);
                    }
                }
            }
        }
    }

    /// `Ctrl+L`: discovers topics, and loads the schema the format needs.
    pub(super) fn discover_kafka(&mut self) {
        if self.schema_loading {
            return;
        }
        let brokers = self.url_text().trim().to_owned();
        if brokers.is_empty() {
            self.status = Some("enter the bootstrap brokers first, e.g. localhost:9092".into());
            return;
        }
        self.status = None;
        self.schema_loading = true;
        self.log
            .push(Level::Info, format!("discovering topics on {brokers}"));
        let key = (brokers, self.insecure);
        let (client, tx) = (self.kafka.client.clone(), self.tx.clone());
        tokio::spawn(async move {
            let result = client
                .discover(&key.0, key.1)
                .await
                .map_err(|e| e.to_string());
            let _ = tx.send(Msg::Kafka(KafkaMsg::Discovered(key, result)));
        });

        let format = self.resolved_format(&self.value_format());
        let registry = match &format {
            ValueFormat::AvroRegistry { url, .. } => Some((url.clone(), false)),
            // another format: check a configured registry for the topic's schema anyway
            _ => {
                let url = self.kafka.registry.lines().join("");
                let url = self.vars.substitute(url.trim(), false);
                (!url.is_empty()).then_some((url, true))
            }
        };
        if let Some((url, probe)) = registry {
            let encoder = self.kafka.encoder.clone();
            encoder.registry().clear();
            let tx = self.tx.clone();
            tokio::spawn(async move {
                let result = encoder
                    .registry()
                    .subjects(&url)
                    .await
                    .map_err(|e| e.to_string());
                let _ = tx.send(Msg::Kafka(KafkaMsg::Subjects { url, probe, result }));
            });
        }
        self.load_kafka_schema();
    }

    /// Loads the schema the format names, to fill the value box with its skeleton.
    fn load_kafka_schema(&mut self) {
        let format = self.resolved_format(&self.value_format());
        let topic = self.topic_text();
        let encoder = self.kafka.encoder.clone();
        let loadable = match &format {
            ValueFormat::AvroFile(path) => !path.as_os_str().is_empty(),
            ValueFormat::AvroRegistry { subject, .. } => subject.is_some() || !topic.is_empty(),
            _ => false,
        };
        if loadable {
            let tx = self.tx.clone();
            tokio::spawn(async move {
                let result = match encoder.schema(&format, &topic).await {
                    Ok(Some((schema, _))) => Ok(schema.skeleton()),
                    Ok(None) => return,
                    Err(e) => Err(e.to_string()),
                };
                let _ = tx.send(Msg::Kafka(KafkaMsg::Schema((format, topic), result)));
            });
        }
    }

    /// Posts the `.avsc` file of the Format box to the registry.
    pub(super) fn register_schema(&mut self) {
        let path = self.kafka.avro_path.lines().join("");
        let url = self.kafka.registry.lines().join("");
        if self.kafka.mode != FormatMode::AvroFile || path.trim().is_empty() {
            self.status =
                Some("choose Avro (file) with Ctrl+O and enter the .avsc path first".into());
            return;
        }
        if url.trim().is_empty() {
            self.status = Some(
                "no registry URL: type it in Avro (registry) mode, or set `registry` under [kafka] in config.toml".into(),
            );
            return;
        }
        let subject = match self.kafka.subject.clone() {
            Some(subject) => subject,
            None if self.topic_text().is_empty() => {
                self.status = Some("enter a topic first: the subject is <topic>-value".into());
                return;
            }
            None => format!("{}-value", self.topic_text()),
        };
        if self.schema_loading {
            return;
        }
        self.schema_loading = true;
        self.status = None;
        let url = self.vars.substitute(url.trim(), false);
        self.log.push(
            Level::Info,
            format!("registering {subject} at {}", redact_url(&url)),
        );
        let path = complete::expand_home(path.trim());
        let (encoder, tx) = (self.kafka.encoder.clone(), self.tx.clone());
        tokio::spawn(async move {
            let result = async {
                let text = std::fs::read_to_string(&path)
                    .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
                let id = encoder
                    .registry()
                    .register(&url, &subject, &text)
                    .await
                    .map_err(|e| e.to_string())?;
                Ok((id, subject))
            }
            .await;
            let _ = tx.send(Msg::Kafka(KafkaMsg::Registered(result)));
        });
    }

    /// `Ctrl+O`: the next value format.
    pub(super) fn next_format(&mut self) {
        self.kafka.mode = self.kafka.mode.next();
        if matches!(
            self.kafka.mode,
            FormatMode::AvroFile | FormatMode::AvroRegistry
        ) {
            self.set_focus(Focus::Schema);
        }
    }

    /// `Ctrl+Y`: whether the Avro writer serializes the value human readable.
    pub(super) fn toggle_human_readable(&mut self) {
        self.kafka.human_readable = !self.kafka.human_readable;
        let state = if self.kafka.human_readable {
            "on"
        } else {
            "off"
        };
        self.notice = Some(format!("Avro human-readable serialization: {state}"));
    }

    /// The discovered partitions of the typed topic, if discovery matches the editor.
    pub fn partition_count(&self) -> Option<usize> {
        let (key, cluster) = self.kafka.cluster.as_ref()?;
        if *key != (self.url_text().trim().to_owned(), self.insecure) {
            return None;
        }
        Some(cluster.topic(&self.topic_text())?.partitions.len())
    }

    /// Moves the partition box through auto and the discovered ids, wrapping around.
    pub(super) fn step_partition(&mut self, delta: isize) {
        let Some(count) = self.partition_count() else {
            self.kafka.partition = None;
            self.notice =
                Some("discover the topic's partitions first (Ctrl+L), or type a number".into());
            return;
        };
        let slots = count as isize + 1;
        let current = self.kafka.partition.map_or(0, |p| p as isize + 1);
        let next = (current + delta).rem_euclid(slots);
        self.kafka.partition = (next > 0).then(|| next as i32 - 1);
    }

    /// Keys of the partition box; `false` when the key is not one of them.
    pub(super) fn partition_key(&mut self, key: KeyEvent) -> bool {
        if !key.modifiers.is_empty() {
            return false;
        }
        match key.code {
            KeyCode::Char(c @ '0'..='9') => {
                let typed = format!(
                    "{}{c}",
                    self.kafka
                        .partition
                        .map(|p| p.to_string())
                        .unwrap_or_default()
                );
                if let Ok(partition) = typed.parse() {
                    self.kafka.partition = Some(partition);
                }
            }
            KeyCode::Backspace => {
                self.kafka.partition = self
                    .kafka
                    .partition
                    .and_then(|p| (p >= 10).then_some(p / 10));
            }
            KeyCode::Char('[') | KeyCode::Down => self.step_partition(-1),
            KeyCode::Char(']') | KeyCode::Up => self.step_partition(1),
            KeyCode::Enter => self.send(),
            _ => return false,
        }
        true
    }

    /// Keys typed in the Format box: the `.avsc` path or the registry URL.
    pub(super) fn format_input(&mut self, key: KeyEvent) {
        if key.code == KeyCode::Enter {
            return self.discover_kafka();
        }
        match self.kafka.mode {
            FormatMode::AvroFile => {
                crate::tui::headers::edit(&mut self.kafka.avro_path, key);
            }
            FormatMode::AvroRegistry => {
                crate::tui::headers::edit(&mut self.kafka.registry, key);
            }
            FormatMode::Text | FormatMode::Json => {}
        }
    }

    pub(super) fn open_kafka_picker(&mut self) {
        let subjects = self.kafka.mode == FormatMode::AvroRegistry && self.focus == Focus::Schema;
        let url = self.resolved_format(&self.value_format());
        let ready = if subjects {
            matches!((&self.kafka.subjects, &url), (Some((from, _)), ValueFormat::AvroRegistry { url, .. }) if from == url)
        } else {
            self.kafka
                .cluster
                .as_ref()
                .is_some_and(|(key, _)| *key == (self.url_text().trim().to_owned(), self.insecure))
        };
        if !ready {
            self.status = Some(if subjects {
                "list the registry's subjects first (Ctrl+L)".into()
            } else {
                "discover the topics first (Ctrl+L)".into()
            });
            return;
        }
        self.status = None;
        self.kafka.picking_subject = subjects;
        self.picker = Some(Picker::default());
    }

    pub(super) fn kafka_picker_matches(&self, filter: &str) -> Vec<PickerItem> {
        let filter = filter.to_lowercase();
        let items: Vec<PickerItem> = if self.kafka.picking_subject {
            let subjects = self.kafka.subjects.iter().flat_map(|(_, s)| s);
            subjects
                .map(|name| PickerItem {
                    group: "Subjects".into(),
                    name: name.clone(),
                    tag: PickerTag::Subject,
                })
                .collect()
        } else {
            let topics = self.kafka.cluster.iter().flat_map(|(_, c)| &c.topics);
            topics
                .filter(|t| {
                    self.kafka.config.show_internal_topics
                        || !(t.name.starts_with("__") || t.name == "_schemas")
                })
                .map(|t| PickerItem {
                    group: "Topics".into(),
                    name: t.name.clone(),
                    tag: PickerTag::Topic(t.partitions.len()),
                })
                .collect()
        };
        items
            .into_iter()
            .filter(|item| item.name.to_lowercase().contains(&filter))
            .collect()
    }

    pub(super) fn pick_kafka(&mut self, name: String) {
        if self.kafka.picking_subject {
            self.kafka.subject = Some(name);
        } else {
            self.kafka.topic = single_line(&name);
            self.kafka.partition = None;
        }
    }
}
