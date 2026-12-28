//! Logging a whole domain object must not reveal messages, replies or secrets.

use std::{
    io::{self, Write},
    sync::{Arc, Mutex},
    time::SystemTime,
};

use homepigeon_core::{
    agent::{ApprovalId, ApprovalRequest, RunOutcome, RunRequest, SessionId},
    channel::{
        Button, ChannelId, ChatId, ChatKind, EventId, Inbound, InboundBody, Outbound, ReplyHandle,
        SenderId,
    },
    sensitive::Sensitive,
};

#[derive(Clone, Default)]
struct Buffer(Arc<Mutex<Vec<u8>>>);

impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn domain_objects_are_redacted_at_every_level() {
    let private = || Sensitive::new("PRIVATE".to_string());
    let buffer = Buffer::default();
    let writer = buffer.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_max_level(tracing::Level::TRACE)
        .with_writer(move || writer.clone())
        .finish();

    tracing::subscriber::with_default(subscriber, || {
        for body in [InboundBody::Text(private()), InboundBody::Action(private())] {
            let inbound = Inbound {
                event_id: EventId::new("event-1"),
                channel: ChannelId::new("line"),
                sender: SenderId::new("user"),
                chat: ChatId::new("chat"),
                chat_kind: ChatKind::Direct,
                occurred_at: SystemTime::now(),
                reply: Some(ReplyHandle::new("PRIVATE")),
                body,
            };
            tracing::info!(?inbound);
        }
        let outbound = Outbound {
            note: None,
            text: private(),
            buttons: vec![Button {
                label: "Allow".into(),
                action: private(),
            }],
        };
        tracing::info!(?outbound);
        let request = RunRequest {
            prompt: private(),
            working_dir: ".".into(),
            resume: None,
            sandbox: None,
        };
        tracing::info!(?request);
        let outcome = RunOutcome {
            session: SessionId::new("session"),
            reply: private(),
        };
        tracing::info!(?outcome);
        let approval = ApprovalRequest {
            id: ApprovalId::new("approval"),
            tool: "Bash".into(),
            input: private(),
        };
        tracing::info!(?approval);
    });

    let output = String::from_utf8(buffer.0.lock().unwrap().clone()).unwrap();
    assert!(output.contains("event-1"), "nothing was logged: {output}");
    assert!(output.contains("[redacted]"));
    assert!(!output.contains("PRIVATE"), "{output}");
}
