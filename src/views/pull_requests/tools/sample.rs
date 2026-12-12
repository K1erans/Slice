//! The examples refer to the same ledger patch as the chapter reader.
use crate::state::PullRequest;

#[derive(Clone)]
pub struct Finding {
    pub file: usize,
    pub line: u32,
    pub level: &'static str,
    pub title: &'static str,
    pub body: &'static str,
    pub source: String,
    pub dismissed: bool,
}
pub fn finding(n: u32, id: usize, source: String) -> Finding {
    let (file, line, level, title, body) = match (n, id) {
        (1482, 0) => (
            1,
            30,
            "High",
            "Two refunds can share the same key",
            "Two refunds for the same amount on one payment produce identical keys. Include a stable refund ID so retries and separate refunds can be distinguished.",
        ),
        (1482, 1) => (
            3,
            7,
            "High",
            "The backfill includes failed refunds",
            "The script loads every refund. Filter by the settled status before sending historical payments to the ledger.",
        ),
        (1482, 2) => (
            3,
            10,
            "Medium",
            "The backfill makes one request at a time",
            "Each request waits for the last one to finish. Use small batches with a concurrency limit and record progress between batches.",
        ),
        (1482, 3) => (
            6,
            5,
            "Medium",
            "Missing coverage for equal refunds",
            "Add a test with two separate refunds for the same amount, followed by a retry of just one refund.",
        ),
        (1482, 4) => (
            2,
            6,
            "High",
            "The migration depends on a manual step",
            "Check that the backfill has completed before dropping the table. A comment alone cannot enforce the deployment order.",
        ),
        (1482, 5) => (
            3,
            18,
            "Low",
            "Error logs may include payment details",
            "Log a redacted error code and the failed batch number so the job can be diagnosed without exposing customer data.",
        ),
        (1482, _) => (
            1,
            30,
            "Low",
            "Give the refund key a named helper",
            "Extract key generation into a shared helper so the backfill and live requests follow the same rule.",
        ),
        (1479, _) => (
            0,
            4,
            "Medium",
            "One failure stops the entire sweep",
            "Record failed rows separately so the remaining pending refunds can still be processed.",
        ),
        (1475, _) => (
            0,
            27,
            "Medium",
            "Validate the configured timeout",
            "Check that the value is a positive duration and provide a fallback when configuration is absent.",
        ),
        (1471, _) => (
            0,
            24,
            "Low",
            "Verify the lockfile update",
            "Check that the lockfile resolves the new version in CI.",
        ),
        _ => (
            0,
            1,
            "Low",
            "Check the changed behaviour",
            "Include a regression test for this change.",
        ),
    };
    Finding {
        file,
        line,
        level,
        title,
        body,
        source,
        dismissed: false,
    }
}

pub struct Step {
    pub file: usize,
    pub title: &'static str,
    pub narration: &'static str,
    pub question: &'static str,
    pub answer: &'static str,
}
pub fn steps(p: &PullRequest) -> Vec<Step> {
    if p.number != 1482 {
        return p
            .files
            .iter()
            .enumerate()
            .map(|(file, _)| Step {
                file,
                title: "Follow the changed behaviour",
                narration: "Read the highlighted change and identify what a caller will see.",
                question: "What would you test first?",
                answer: "Start with the expected result, then check the failure and retry paths.",
            })
            .collect();
    }
    vec![
        Step {
            file: 0,
            title: "Start with a refund request",
            narration: "The service loads the payment and checks that it can be refunded. It now asks the ledger to book the refund and returns a receipt.",
            question: "When does the service publish the event?",
            answer: "After the ledger returns a receipt. A failed request should never publish a success event.",
        },
        Step {
            file: 1,
            title: "Follow the request into the ledger",
            narration: "The client converts money into minor units, creates a retry key and sends the request. The receipt is validated on the way back.",
            question: "Can two different refunds have the same key?",
            answer: "Yes. The key contains the payment and amount. A separate refund ID would distinguish two refunds for the same amount.",
        },
        Step {
            file: 4,
            title: "Trace the receipt to subscribers",
            narration: "The event map now accepts a refund receipt. Subscribers can use the same typed payload returned to the caller.",
            question: "Which event carries the receipt?",
            answer: "The refund.created event is mapped to RefundReceipt.",
        },
        Step {
            file: 6,
            title: "Check the observable outcome",
            narration: "The new tests exercise the ledger and verify that the service publishes the receipt. The remaining risk is how retries interact with separate refunds.",
            question: "Which scenario would close the gap?",
            answer: "Book two equal refunds for one payment, then retry the second request and check the ledger count.",
        },
    ]
}

pub fn answer(n: u32, q: &str, file: Option<&str>) -> &'static str {
    let q = q.to_lowercase();
    match n {
        1482 if q.contains("test") => {
            "Test two legitimate refunds for the same payment and amount, then retry just one. The ledger should contain two refunds, and retries should reuse the original receipt."
        }
        1482 if q.contains("migration") || file.is_some_and(|p| p.ends_with(".sql") || p.contains("backfill")) => {
            "The migration drops the local refunds table. First reconcile the backfill with the ledger, exclude failed refunds and verify a recovery snapshot."
        }
        1482 if q.contains("key") || q.contains("risk") || file.is_some_and(|p| p.ends_with("client.ts")) => {
            "The key is built from payment ID and amount. That handles retries but also collapses two legitimate refunds of the same amount. Include a stable refund ID."
        }
        1482 => {
            "The refund service now asks the ledger to book a refund. It publishes refund.created with the resulting receipt and returns that receipt to the caller."
        }
        1479 => "The job retries pending refunds older than an hour. Each ledger request is awaited in order.",
        1475 => "The timeout now comes from configuration. A fallback would cover environments that have no configured value.",
        1471 => "This updates the allowed version of zod. Check the lockfile and validation tests.",
        _ => "Review the changed lines alongside their caller and add a test for the failure path.",
    }
}
