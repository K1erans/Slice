//! The reference app's GUIDE_EXTENDED_SCHEMA: the organizer's base schema with
//! the door, sketch, whiteboard and deep-read extensions. Every object is
//! closed and lists every field as required, the subset that both Claude's
//! `--json-schema` and Codex's strict output schema accept.

use serde_json::{Value, json};

pub(super) fn schema() -> Value {
    let reference = json!({
        "type": "object",
        "properties": { "file": { "type": "string" }, "start": { "type": "integer" }, "end": { "type": "integer" } },
        "required": ["file", "start", "end"],
        "additionalProperties": false,
    });
    let refs = json!({ "type": "array", "items": reference });
    let quiz_item = json!({
        "type": "object",
        "properties": {
            "kind": { "type": "string", "enum": ["why", "tradeoff", "fails", "attack", "behaviour"] },
            "question": { "type": "string" },
            "options": { "type": "array", "items": { "type": "string" } },
            "answer": { "type": "integer" },
            "explanation": { "type": "string" },
            "refs": refs,
            "decision": { "type": "integer" },
        },
        "required": ["kind", "question", "options", "answer", "explanation", "refs", "decision"],
        "additionalProperties": false,
    });
    let door = json!({
        "type": "object",
        "properties": {
            "kind": { "type": "string", "enum": ["one-way", "two-way"] },
            "reason": { "type": "string" },
            "blastRadius": { "type": "string" },
            "ramifications": { "type": "string" },
        },
        "required": ["kind", "reason", "blastRadius", "ramifications"],
        "additionalProperties": false,
    });
    let sketch = json!({
        "type": "object",
        "properties": {
            "format": { "type": "string", "enum": ["diff", "tree", "pseudocode"] },
            "label": { "type": "string" },
            "content": { "type": "string" },
        },
        "required": ["format", "label", "content"],
        "additionalProperties": false,
    });
    let deep_read = json!({
        "type": "object",
        "properties": {
            "pseudocode": { "type": "string" },
            "callStack": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "fn": { "type": "string" },
                        "file": { "type": "string" },
                        "line": { "type": "integer" },
                        "note": { "type": "string" },
                    },
                    "required": ["fn", "file", "line", "note"],
                    "additionalProperties": false,
                },
            },
            "checks": { "type": "array", "items": quiz_item },
            "evidence": {
                "type": "object",
                "properties": { "before": { "type": "string" }, "after": { "type": "string" }, "proof": { "type": "string" } },
                "required": ["before", "after", "proof"],
                "additionalProperties": false,
            },
            "prompts": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "question": { "type": "string" },
                        "answer": { "type": "string" },
                        "refs": refs,
                        "decision": { "type": "integer" },
                    },
                    "required": ["question", "answer", "refs", "decision"],
                    "additionalProperties": false,
                },
            },
        },
        "required": ["pseudocode", "callStack", "checks", "evidence", "prompts"],
        "additionalProperties": false,
    });
    let whiteboard = json!({
        "type": "object",
        "properties": {
            "summary": { "type": "string" },
            "deviations": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": { "planned": { "type": "string" }, "built": { "type": "string" }, "refs": refs },
                    "required": ["planned", "built", "refs"],
                    "additionalProperties": false,
                },
            },
            "decisions": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "area": { "type": "string" },
                        "choice": { "type": "string" },
                        "provenance": { "type": "string", "enum": ["stated", "inferred", "default", "guess"] },
                        "evidence": { "type": "string" },
                        "alternative": { "type": "string" },
                        "matters": { "type": "string" },
                        "refs": refs,
                    },
                    "required": ["area", "choice", "provenance", "evidence", "alternative", "matters", "refs"],
                    "additionalProperties": false,
                },
            },
            "weakestPoint": { "type": "string" },
            "hardestQuestion": {
                "type": "object",
                "properties": { "question": { "type": "string" }, "answer": { "type": "string" } },
                "required": ["question", "answer"],
                "additionalProperties": false,
            },
            "failures": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": { "trigger": { "type": "string" }, "outcome": { "type": "string" } },
                    "required": ["trigger", "outcome"],
                    "additionalProperties": false,
                },
            },
            "notVerified": { "type": "array", "items": { "type": "string" } },
            "quiz": { "type": "array", "items": quiz_item },
        },
        "required": ["summary", "deviations", "decisions", "weakestPoint", "hardestQuestion", "failures", "notVerified", "quiz"],
        "additionalProperties": false,
    });
    json!({
        "type": "object",
        "properties": {
            "title": { "type": "string" },
            "intent": { "type": "string" },
            "sections": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "title": { "type": "string" },
                        "overview": { "type": "string" },
                        "diffs": {
                            "type": "array",
                            "items": {
                                "type": "object",
                                "properties": { "file": { "type": "string" }, "summary": { "type": "string" } },
                                "required": ["file", "summary"],
                                "additionalProperties": false,
                            },
                        },
                        "door": door,
                        "sketch": sketch,
                        "deepRead": deep_read,
                    },
                    "required": ["title", "overview", "diffs", "door", "sketch", "deepRead"],
                    "additionalProperties": false,
                },
            },
            "unplacedFiles": { "type": "array", "items": { "type": "string" } },
            "whiteboard": whiteboard,
        },
        "required": ["title", "intent", "sections", "unplacedFiles", "whiteboard"],
        "additionalProperties": false,
    })
}
