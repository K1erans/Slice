//! Built-in starter catalog of popular external APIs (presets).
//!
//! Maps a short preset slug (`stripe`, `github`, `openai`, ...) to its official OpenAPI spec, changelog RSS feed,
//! official SDK release repos, package names (for lockfile discovery), and known base URLs.

use crate::api_bot::manifest::{ApiSource, GitSpec};

/// One built-in API preset.
#[derive(Clone, Debug)]
pub struct Preset {
    pub slug: &'static str,
    pub name: &'static str,
    pub openapi_url: Option<&'static str>,
    pub git_spec: Option<(&'static str, &'static str)>,
    pub changelog_rss: Option<&'static str>,
    pub sdk_repos: &'static [&'static str],
    /// Package names across npm, Cargo, PyPI, Go, RubyGems for lockfile auto-discovery.
    pub packages: &'static [&'static str],
    /// Base URL hosts/prefixes for raw HTTP discovery.
    pub base_urls: &'static [&'static str],
}

impl Preset {
    /// Expands this preset into concrete [`ApiSource`] entries.
    pub fn sources(&self) -> Vec<ApiSource> {
        let mut out = Vec::new();
        if let Some(url) = self.openapi_url {
            out.push(ApiSource::Openapi(url.to_string()));
        }
        if let Some((repo, path)) = self.git_spec {
            out.push(ApiSource::GitSpec(GitSpec {
                repo: Some(repo.to_string()),
                path: path.to_string(),
                git_ref: None,
            }));
        }
        if let Some(rss) = self.changelog_rss {
            out.push(ApiSource::ChangelogRss(rss.to_string()));
        }
        for repo in self.sdk_repos {
            out.push(ApiSource::SdkReleases(format!("github:{repo}")));
        }
        out
    }
}

/// Starter built-in catalog of 20 high-value external APIs.
pub const PRESETS: &[Preset] = &[
    Preset {
        slug: "stripe",
        name: "Stripe",
        openapi_url: Some("https://raw.githubusercontent.com/stripe/openapi/master/openapi/spec3.json"),
        git_spec: None,
        changelog_rss: Some("https://docs.stripe.com/changelog/rss.xml"),
        sdk_repos: &["stripe/stripe-node", "stripe/stripe-python", "stripe/stripe-go"],
        packages: &["stripe", "async-stripe", "github.com/stripe/stripe-go"],
        base_urls: &["api.stripe.com"],
    },
    Preset {
        slug: "github",
        name: "GitHub REST API",
        openapi_url: Some("https://raw.githubusercontent.com/github/rest-api-description/main/descriptions/api.github.com/api.github.com.json"),
        git_spec: None,
        changelog_rss: Some("https://github.blog/changelog/feed/"),
        sdk_repos: &["octokit/rest.js", "octokit/octokit.js"],
        packages: &["@octokit/rest", "@octokit/core", "octokit", "octocrab", "PyGithub"],
        base_urls: &["api.github.com"],
    },
    Preset {
        slug: "openai",
        name: "OpenAI",
        openapi_url: Some("https://raw.githubusercontent.com/openai/openai-openapi/master/openapi.yaml"),
        git_spec: None,
        changelog_rss: None,
        sdk_repos: &["openai/openai-node", "openai/openai-python"],
        packages: &["openai", "async-openai"],
        base_urls: &["api.openai.com"],
    },
    Preset {
        slug: "anthropic",
        name: "Anthropic",
        openapi_url: None,
        git_spec: None,
        changelog_rss: None,
        sdk_repos: &["anthropics/anthropic-sdk-typescript", "anthropics/anthropic-sdk-python"],
        packages: &["@anthropic-ai/sdk", "anthropic"],
        base_urls: &["api.anthropic.com"],
    },
    Preset {
        slug: "twilio",
        name: "Twilio",
        openapi_url: Some("https://raw.githubusercontent.com/twilio/twilio-oai/main/spec/json/twilio_api_v2010.json"),
        git_spec: None,
        changelog_rss: Some("https://www.twilio.com/en-us/changelog/rss.xml"),
        sdk_repos: &["twilio/twilio-node", "twilio/twilio-python"],
        packages: &["twilio"],
        base_urls: &["api.twilio.com"],
    },
    Preset {
        slug: "resend",
        name: "Resend",
        openapi_url: Some("https://raw.githubusercontent.com/resend/resend-openapi/main/resend.yaml"),
        git_spec: None,
        changelog_rss: Some("https://resend.com/changelog/rss.xml"),
        sdk_repos: &["resend/resend-node", "resend/resend-python", "resend/resend-rust"],
        packages: &["resend", "resend-rs"],
        base_urls: &["api.resend.com"],
    },
    Preset {
        slug: "cloudflare",
        name: "Cloudflare",
        openapi_url: Some("https://raw.githubusercontent.com/cloudflare/api-schemas/main/openapi.json"),
        git_spec: None,
        changelog_rss: Some("https://developers.cloudflare.com/changelog/rss/index.xml"),
        sdk_repos: &["cloudflare/cloudflare-typescript", "cloudflare/cloudflare-python"],
        packages: &["cloudflare"],
        base_urls: &["api.cloudflare.com"],
    },
    Preset {
        slug: "slack",
        name: "Slack",
        openapi_url: None,
        git_spec: None,
        changelog_rss: Some("https://api.slack.com/changelog/rss.xml"),
        sdk_repos: &["slackapi/node-slack-sdk", "slackapi/python-slack-sdk"],
        packages: &["@slack/web-api", "@slack/bolt", "slack-sdk", "slack_sdk"],
        base_urls: &["slack.com/api"],
    },
    Preset {
        slug: "shopify",
        name: "Shopify",
        openapi_url: None,
        git_spec: None,
        changelog_rss: Some("https://shopify.dev/changelog/feed.xml"),
        sdk_repos: &["Shopify/shopify-api-js", "Shopify/shopify_python_api"],
        packages: &["@shopify/shopify-api", "ShopifyAPI"],
        base_urls: &["myshopify.com/admin/api"],
    },
    Preset {
        slug: "linear",
        name: "Linear",
        openapi_url: None,
        git_spec: None,
        changelog_rss: Some("https://linear.app/changelog/rss.xml"),
        sdk_repos: &["linear/linear"],
        packages: &["@linear/sdk"],
        base_urls: &["api.linear.app"],
    },
    Preset {
        slug: "sendgrid",
        name: "SendGrid",
        openapi_url: Some("https://raw.githubusercontent.com/sendgrid/sendgrid-oai/main/oai_stoplight.json"),
        git_spec: None,
        changelog_rss: None,
        sdk_repos: &["sendgrid/sendgrid-nodejs", "sendgrid/sendgrid-python"],
        packages: &["@sendgrid/mail", "sendgrid"],
        base_urls: &["api.sendgrid.com"],
    },
    Preset {
        slug: "supabase",
        name: "Supabase",
        openapi_url: None,
        git_spec: None,
        changelog_rss: Some("https://supabase.com/changelog/rss.xml"),
        sdk_repos: &["supabase/supabase-js", "supabase/supabase-py"],
        packages: &["@supabase/supabase-js", "supabase"],
        base_urls: &["api.supabase.com"],
    },
    Preset {
        slug: "vercel",
        name: "Vercel",
        openapi_url: Some("https://openapi.vercel.sh"),
        git_spec: None,
        changelog_rss: Some("https://vercel.com/changelog/rss.xml"),
        sdk_repos: &["vercel/sdk"],
        packages: &["@vercel/sdk"],
        base_urls: &["api.vercel.com"],
    },
    Preset {
        slug: "clerk",
        name: "Clerk",
        openapi_url: None,
        git_spec: None,
        changelog_rss: Some("https://clerk.com/changelog/rss.xml"),
        sdk_repos: &["clerk/javascript"],
        packages: &["@clerk/backend", "@clerk/nextjs", "@clerk/express", "clerk-backend-api"],
        base_urls: &["api.clerk.com"],
    },
    Preset {
        slug: "plaid",
        name: "Plaid",
        openapi_url: Some("https://raw.githubusercontent.com/plaid/plaid-openapi/master/2020-09-14.yml"),
        git_spec: None,
        changelog_rss: None,
        sdk_repos: &["plaid/plaid-node", "plaid/plaid-python"],
        packages: &["plaid", "plaid-python"],
        base_urls: &["production.plaid.com", "sandbox.plaid.com"],
    },
    Preset {
        slug: "postmark",
        name: "Postmark",
        openapi_url: None,
        git_spec: None,
        changelog_rss: None,
        sdk_repos: &["ActiveCampaign/postmark.js"],
        packages: &["postmark"],
        base_urls: &["api.postmarkapp.com"],
    },
    Preset {
        slug: "datadog",
        name: "Datadog",
        openapi_url: None,
        git_spec: None,
        changelog_rss: None,
        sdk_repos: &["DataDog/datadog-api-client-typescript", "DataDog/datadog-api-client-python"],
        packages: &["@datadog/datadog-api-client", "datadog-api-client"],
        base_urls: &["api.datadoghq.com"],
    },
    Preset {
        slug: "sentry",
        name: "Sentry",
        openapi_url: None,
        git_spec: None,
        changelog_rss: None,
        sdk_repos: &["getsentry/sentry-javascript", "getsentry/sentry-python", "getsentry/sentry-rust"],
        packages: &["@sentry/node", "@sentry/browser", "sentry-sdk", "sentry"],
        base_urls: &["sentry.io/api"],
    },
    Preset {
        slug: "pagerduty",
        name: "PagerDuty",
        openapi_url: None,
        git_spec: None,
        changelog_rss: None,
        sdk_repos: &["PagerDuty/pdpyras"],
        packages: &["@pagerduty/pdjs", "pdpyras", "pagerduty"],
        base_urls: &["api.pagerduty.com"],
    },
    Preset {
        slug: "jira",
        name: "Jira Cloud",
        openapi_url: Some("https://developer.atlassian.com/cloud/jira/platform/swagger-v3.v3.json"),
        git_spec: None,
        changelog_rss: Some("https://developer.atlassian.com/cloud/jira/platform/changelog/rss.xml"),
        sdk_repos: &["MrRefactoring/jira.js"],
        packages: &["jira.js", "jira"],
        base_urls: &["atlassian.net/rest/api"],
    },
];

/// Package ecosystem for exact SDK-to-release matching (so e.g. `stripe/stripe-go` is never compared against npm
/// `stripe` or Cargo `async-stripe`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum SdkEcosystem {
    Npm,
    Cargo,
    PyPi,
    Go,
}

/// Maps a known GitHub SDK release repository (`owner/repo` or `github:owner/repo`) to its exact
/// `(ecosystem, package_name)` pairs so unrelated ecosystems never trigger false major-bump alerts.
pub fn sdk_packages_for_repo(sdk_repo: &str) -> &'static [(SdkEcosystem, &'static str)] {
    let repo = sdk_repo.strip_prefix("github:").unwrap_or(sdk_repo);
    match repo {
        "stripe/stripe-node" => &[(SdkEcosystem::Npm, "stripe")],
        "stripe/stripe-python" => &[(SdkEcosystem::PyPi, "stripe")],
        "stripe/stripe-go" => &[(SdkEcosystem::Go, "github.com/stripe/stripe-go")],
        "octokit/rest.js" => &[(SdkEcosystem::Npm, "@octokit/rest")],
        "octokit/octokit.js" => &[(SdkEcosystem::Npm, "octokit"), (SdkEcosystem::Npm, "@octokit/core")],
        "openai/openai-node" => &[(SdkEcosystem::Npm, "openai")],
        "openai/openai-python" => &[(SdkEcosystem::PyPi, "openai")],
        "anthropics/anthropic-sdk-typescript" => &[(SdkEcosystem::Npm, "@anthropic-ai/sdk")],
        "anthropics/anthropic-sdk-python" => &[(SdkEcosystem::PyPi, "anthropic")],
        "twilio/twilio-node" => &[(SdkEcosystem::Npm, "twilio")],
        "twilio/twilio-python" => &[(SdkEcosystem::PyPi, "twilio")],
        "resend/resend-node" => &[(SdkEcosystem::Npm, "resend")],
        "resend/resend-python" => &[(SdkEcosystem::PyPi, "resend")],
        "resend/resend-rust" => &[(SdkEcosystem::Cargo, "resend-rs")],
        "cloudflare/cloudflare-typescript" => &[(SdkEcosystem::Npm, "cloudflare")],
        "cloudflare/cloudflare-python" => &[(SdkEcosystem::PyPi, "cloudflare")],
        "slackapi/node-slack-sdk" => &[(SdkEcosystem::Npm, "@slack/web-api"), (SdkEcosystem::Npm, "@slack/bolt")],
        "slackapi/python-slack-sdk" => &[(SdkEcosystem::PyPi, "slack-sdk"), (SdkEcosystem::PyPi, "slack_sdk")],
        "Shopify/shopify-api-js" => &[(SdkEcosystem::Npm, "@shopify/shopify-api")],
        "Shopify/shopify_python_api" => &[(SdkEcosystem::PyPi, "ShopifyAPI")],
        "linear/linear" => &[(SdkEcosystem::Npm, "@linear/sdk")],
        "sendgrid/sendgrid-nodejs" => &[(SdkEcosystem::Npm, "@sendgrid/mail")],
        "sendgrid/sendgrid-python" => &[(SdkEcosystem::PyPi, "sendgrid")],
        "supabase/supabase-js" => &[(SdkEcosystem::Npm, "@supabase/supabase-js")],
        "supabase/supabase-py" => &[(SdkEcosystem::PyPi, "supabase")],
        "vercel/sdk" => &[(SdkEcosystem::Npm, "@vercel/sdk")],
        "clerk/javascript" => &[
            (SdkEcosystem::Npm, "@clerk/backend"),
            (SdkEcosystem::Npm, "@clerk/nextjs"),
            (SdkEcosystem::Npm, "@clerk/express"),
        ],
        "plaid/plaid-node" => &[(SdkEcosystem::Npm, "plaid")],
        "plaid/plaid-python" => &[(SdkEcosystem::PyPi, "plaid-python")],
        "ActiveCampaign/postmark.js" => &[(SdkEcosystem::Npm, "postmark")],
        "DataDog/datadog-api-client-typescript" => &[(SdkEcosystem::Npm, "@datadog/datadog-api-client")],
        "DataDog/datadog-api-client-python" => &[(SdkEcosystem::PyPi, "datadog-api-client")],
        "getsentry/sentry-javascript" => &[(SdkEcosystem::Npm, "@sentry/node"), (SdkEcosystem::Npm, "@sentry/browser")],
        "getsentry/sentry-python" => &[(SdkEcosystem::PyPi, "sentry-sdk")],
        "getsentry/sentry-rust" => &[(SdkEcosystem::Cargo, "sentry")],
        "PagerDuty/pdpyras" => &[(SdkEcosystem::PyPi, "pdpyras")],
        "MrRefactoring/jira.js" => &[(SdkEcosystem::Npm, "jira.js")],
        _ => &[],
    }
}

/// Looks up a built-in preset by slug (case-insensitive).
pub fn find_preset(slug: &str) -> Option<&'static Preset> {
    PRESETS
        .iter()
        .find(|p| p.slug.eq_ignore_ascii_case(slug.trim()))
}

/// Finds all presets matching a package name (e.g. `"stripe"`, `"@octokit/rest"`).
pub fn presets_for_package(package: &str) -> Vec<&'static Preset> {
    let package = package.trim();
    PRESETS
        .iter()
        .filter(|p| p.packages.iter().any(|pkg| pkg.eq_ignore_ascii_case(package)))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn all_presets_have_unique_slugs_and_valid_sources() {
        let mut slugs = HashSet::new();
        for p in PRESETS {
            assert!(slugs.insert(p.slug), "duplicate preset {}", p.slug);
            assert!(!p.sources().is_empty(), "preset {} has no sources", p.slug);
            if let Some(url) = p.openapi_url {
                assert!(crate::api_bot::safe_spec_url(url, false), "{url}");
            }
            if let Some(rss) = p.changelog_rss {
                assert!(crate::api_bot::safe_spec_url(rss, false), "{rss}");
            }
        }
        assert!(PRESETS.len() >= 15);
        assert_eq!(find_preset("STRIPE").unwrap().slug, "stripe");
        assert_eq!(presets_for_package("@octokit/rest")[0].slug, "github");
    }
}
