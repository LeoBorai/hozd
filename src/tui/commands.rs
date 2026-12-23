use crate::client::Kind;

/// Something the user can do with one key; the keybindings menu lists and runs these.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    NextPanel,
    PrevPanel,
    BackToList,
    Send,
    Cancel,
    ToggleKind,
    ToggleRequestTab,
    NextBodyType,
    NewRequest,
    NextMethod,
    PrevMethod,
    PickMethod,
    LoadSchema,
    ToggleSchemaSource,
    ToggleTls,
    NextFormat,
    ToggleHumanReadable,
    RegisterSchema,
    OpenLog,
    ToggleVariablesPanel,
    ToggleVars,
    NextPreviewFormat,
    CopyPreview,
    ExportResponse,
    Quit,
}

/// One row of the keybindings menu.
#[derive(Debug, Clone, Copy)]
pub struct Command {
    pub key: &'static str,
    pub description: &'static str,
    pub action: Action,
    /// `None`: both modes.
    pub only: Option<Kind>,
}

const fn cmd(
    key: &'static str,
    description: &'static str,
    action: Action,
    only: Option<Kind>,
) -> Command {
    Command {
        key,
        description,
        action,
        only,
    }
}

pub const COMMANDS: &[Command] = &[
    cmd(
        "<ctrl+n>",
        "New request: clear the form",
        Action::NewRequest,
        None,
    ),
    cmd("<tab>", "Focus next panel", Action::NextPanel, None),
    cmd(
        "<shift+tab>",
        "Focus previous panel",
        Action::PrevPanel,
        None,
    ),
    cmd(
        "<esc>",
        "Back to the request list",
        Action::BackToList,
        None,
    ),
    cmd(
        "<ctrl+s>",
        "Send the request (WebSocket: connect, then send the body)",
        Action::Send,
        None,
    ),
    cmd(
        "<ctrl+x>",
        "Cancel the call in flight (WebSocket: close)",
        Action::Cancel,
        None,
    ),
    cmd(
        "<ctrl+g>",
        "Cycle REST, GraphQL, gRPC, WebSocket and Kafka",
        Action::ToggleKind,
        None,
    ),
    cmd(
        "<ctrl+t>",
        "Switch the request box between body and headers (GraphQL: query, variables, headers)",
        Action::ToggleRequestTab,
        None,
    ),
    cmd(
        "<ctrl+y>",
        "Next body type: text, JSON, raw JSON, form, multipart, file",
        Action::NextBodyType,
        Some(Kind::Http),
    ),
    cmd(
        "<ctrl+p>",
        "Previous HTTP method",
        Action::PrevMethod,
        Some(Kind::Http),
    ),
    cmd(
        "<ctrl+p>",
        "Pick the gRPC method",
        Action::PickMethod,
        Some(Kind::Grpc),
    ),
    cmd(
        "<ctrl+l>",
        "Load the schema",
        Action::LoadSchema,
        Some(Kind::Grpc),
    ),
    cmd(
        "<ctrl+p>",
        "Pick a query or mutation from the introspected schema",
        Action::PickMethod,
        Some(Kind::Graphql),
    ),
    cmd(
        "<ctrl+l>",
        "Introspect the endpoint for its schema",
        Action::LoadSchema,
        Some(Kind::Graphql),
    ),
    cmd(
        "<ctrl+o>",
        "Switch the schema source (reflection or file)",
        Action::ToggleSchemaSource,
        Some(Kind::Grpc),
    ),
    cmd(
        "<ctrl+k>",
        "Toggle TLS certificate verification",
        Action::ToggleTls,
        Some(Kind::Grpc),
    ),
    cmd(
        "<ctrl+p>",
        "Pick a topic (in the Format box: a registry subject)",
        Action::PickMethod,
        Some(Kind::Kafka),
    ),
    cmd(
        "<ctrl+l>",
        "Discover topics and partitions, and load the Avro schema",
        Action::LoadSchema,
        Some(Kind::Kafka),
    ),
    cmd(
        "<ctrl+o>",
        "Next value format: text, JSON, Avro (file), Avro (registry)",
        Action::NextFormat,
        Some(Kind::Kafka),
    ),
    cmd(
        "<ctrl+y>",
        "Toggle Avro human-readable serialization for this record",
        Action::ToggleHumanReadable,
        Some(Kind::Kafka),
    ),
    cmd(
        "<ctrl+k>",
        "Toggle TLS without certificate verification",
        Action::ToggleTls,
        Some(Kind::Kafka),
    ),
    cmd(
        "<enter>",
        "Register this schema: post the .avsc file to the Schema Registry",
        Action::RegisterSchema,
        Some(Kind::Kafka),
    ),
    cmd("<ctrl+e>", "Open the log", Action::OpenLog, None),
    cmd(
        "<ctrl+s>",
        "In the response box or reader: save the response to a file (@ finds files, ~ is home)",
        Action::ExportResponse,
        None,
    ),
    cmd(
        "<ctrl+v>",
        "Switch the left bottom panel between Logs and Variables",
        Action::ToggleVariablesPanel,
        None,
    ),
    cmd(
        "<ctrl+b>",
        "Toggle $variables in the current section (URL params, headers or body)",
        Action::ToggleVars,
        None,
    ),
    cmd(
        "<ctrl+f>",
        "Request preview format: HTTP, cURL, HAR (HTTP Archive)",
        Action::NextPreviewFormat,
        None,
    ),
    cmd(
        "<f2>",
        "Copy the request preview in its format",
        Action::CopyPreview,
        None,
    ),
    cmd("<ctrl+c>", "Quit", Action::Quit, None),
];

/// The commands that apply to `kind`, in menu order.
pub fn commands_for(kind: Kind) -> Vec<&'static Command> {
    COMMANDS
        .iter()
        .filter(|c| c.only.is_none_or(|k| k == kind))
        .collect()
}
