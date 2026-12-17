//! One ordered SSH byte stream. Only EOF between complete envelopes is clean.
use serde::{Deserialize, Serialize};
use slice_core::harness::Tools;
use slice_core::protocol::{self, Request, VERSION};
use std::io;
use tear_host::{Choice, Failure, Host, HostCtx, Hosts, Test, TestInfo, World, serve_tests};

#[derive(Clone, Copy, Serialize, Deserialize)]
#[serde(tag = "op")]
enum Action {
    Header { bytes: usize },
    Body,
    Finish,
    Disconnect,
}

struct Stream {
    frame: Vec<u8>,
    wire: Vec<u8>,
}

struct Frames;

impl Host for Frames {
    type App = Stream;
    type Action = Action;
    type Reply = ();
    type Snap = usize;

    fn open(&self, _: &HostCtx) -> Result<Stream, Failure> {
        let mut frame = Vec::new();
        protocol::encode(1, &Request::Hello { version: VERSION })
            .and_then(|bytes| protocol::write_frame(&mut frame, &bytes))
            .map_err(|e| Failure::assert("encode-hello", e.to_string()))?;
        Ok(Stream {
            frame,
            wire: Vec::new(),
        })
    }

    fn act(&self, s: &mut Stream, a: Action, ctx: &HostCtx) -> Result<(), Failure> {
        let offset = s.wire.len() % s.frame.len();
        match a {
            Action::Header { bytes } => s.wire.extend_from_slice(&s.frame[..bytes]),
            Action::Body => s.wire.extend_from_slice(&s.frame[offset..5]),
            Action::Finish => s.wire.extend_from_slice(&s.frame[offset..]),
            Action::Disconnect => {
                let mut wire = std::mem::take(&mut s.wire);
                // Test-only fault: lose the final payload byte of a complete write.
                if ctx.bug.is_some() && offset == 0 {
                    wire.pop();
                }
                let result =
                    protocol::serve(wire.as_slice(), io::sink(), "fixture", Tools::system());
                match (offset, result) {
                    (0, Ok(())) => {}
                    (0, Err(e)) => return Err(Failure::assert("complete-stream", e.to_string())),
                    (_, Err(e)) if e.kind() == io::ErrorKind::UnexpectedEof => {}
                    (_, other) => {
                        return Err(Failure::assert(
                            "truncated-frame",
                            format!("EOF {offset} bytes into a frame returned {other:?}"),
                        ));
                    }
                }
            }
        }
        Ok(())
    }

    fn observe(&self, s: &Stream, _: &HostCtx) -> Option<usize> {
        Some(s.wire.len())
    }
}

impl Test for Frames {
    type State = ();
    type Action = Action;

    fn info(&self) -> TestInfo {
        TestInfo {
            id: "frames".into(),
            description: Some("Disconnect during a Slice server frame".into()),
            max_steps: Some(10),
            hosts: vec!["stream".into()],
            bug: Some("drop-last-byte".into()),
            services: None,
            concurrency: None,
            allow_pending: None,
            processes: None,
        }
    }

    fn hosts(&self) -> Hosts {
        Hosts::new().host("stream", Frames)
    }
    fn state(&self) {}

    fn choices(&self, w: &World<'_, ()>) -> Vec<Choice<Action>> {
        let s = w.app::<Stream>("stream");
        let offset = s.wire.len() % s.frame.len();
        let mut actions = vec![Choice::exact(Action::Finish)];
        if offset == 0 {
            actions.extend((1..=3).map(|bytes| Choice::exact(Action::Header { bytes })));
        }
        if offset < 5 {
            actions.push(Choice::exact(Action::Body));
        }
        if !s.wire.is_empty() {
            actions.push(Choice::exact(Action::Disconnect).weight(3));
        }
        actions
    }

    fn act(&self, w: &mut World<'_, ()>, action: Action) -> Result<(), Failure> {
        w.send("stream", action);
        Ok(())
    }
}

fn main() {
    serve_tests(vec![Box::new(Frames)]).unwrap();
}
