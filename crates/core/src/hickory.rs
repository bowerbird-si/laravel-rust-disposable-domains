use std::sync::{Arc, LazyLock};
use std::time::Duration;

use hickory_resolver::TokioResolver;
use hickory_resolver::net::{DnsError, NetError};
use hickory_resolver::proto::op::ResponseCode;
use hickory_resolver::proto::rr::{RData, RecordType};

use crate::mx::{MxFuture, MxLookupError, MxResolver};

/// The time [`HickoryMxResolver::new`] lets one lookup take.
pub const DEFAULT_LOOKUP_TIMEOUT: Duration = Duration::from_secs(5);

/// Reads MX records with the operating system's DNS configuration, through `hickory-resolver`.
/// PHP's default is `dns_get_record($domain, DNS_MX)`.
///
/// Available with the `hickory` feature. The resolver is created from the system configuration on
/// first use. A name that does not exist, or has no MX record, resolves to no hosts; any other
/// failure is an error. One lookup takes at most [`DEFAULT_LOOKUP_TIMEOUT`], or the time set with
/// [`HickoryMxResolver::timeout`].
///
/// Hickory caches answers in this process for as long as their DNS time to live says. The service
/// keeps its own [cache](crate::Builder::mx_cache) of normalised targets on top.
#[derive(Clone, Debug)]
pub struct HickoryMxResolver(Arc<System>);

#[derive(Debug)]
struct System {
    timeout: Duration,
    resolver: LazyLock<Result<TokioResolver, Arc<MxLookupError>>>,
}

impl Default for HickoryMxResolver {
    fn default() -> Self {
        Self::new()
    }
}

impl HickoryMxResolver {
    /// A resolver with the system's DNS configuration and the default timeout.
    pub fn new() -> Self {
        Self::with_timeout(DEFAULT_LOOKUP_TIMEOUT)
    }

    /// Sets the longest time one lookup may take. A zero duration is replaced by the default.
    pub fn timeout(self, timeout: Duration) -> Self {
        Self::with_timeout(if timeout.is_zero() {
            DEFAULT_LOOKUP_TIMEOUT
        } else {
            timeout
        })
    }

    fn with_timeout(timeout: Duration) -> Self {
        Self(Arc::new(System {
            timeout,
            resolver: LazyLock::new(|| system_resolver().map_err(Arc::new)),
        }))
    }
}

fn system_resolver() -> Result<TokioResolver, MxLookupError> {
    let mut builder = TokioResolver::builder_tokio().map_err(MxLookupError::new)?;
    // The resolver bounds each attempt; the resolver here bounds the whole lookup.
    builder.options_mut().attempts = 1;
    builder.build().map_err(MxLookupError::new)
}

impl MxResolver for HickoryMxResolver {
    fn mx_hosts(&self, domain: String) -> MxFuture {
        let this = Arc::clone(&self.0);
        Box::pin(async move {
            let resolver = match &*this.resolver {
                Ok(resolver) => resolver,
                Err(error) => return Err(MxLookupError::new(Arc::clone(error))),
            };
            // The final dot makes the name absolute, so no search domain is appended.
            let lookup = tokio::time::timeout(
                this.timeout,
                resolver.lookup(format!("{domain}."), RecordType::MX),
            )
            .await;
            let answers = match lookup {
                Ok(Ok(answers)) => answers.answers().to_vec(),
                Ok(Err(error)) if is_no_records(&error) => Vec::new(),
                Ok(Err(error)) => return Err(MxLookupError::new(error)),
                Err(_) => {
                    return Err(MxLookupError::new(std::io::Error::new(
                        std::io::ErrorKind::TimedOut,
                        format!("the MX lookup for `{domain}` took longer than {:?}", this.timeout),
                    )));
                }
            };
            Ok(answers
                .iter()
                .filter_map(|record| match &record.data {
                    RData::MX(mx) => Some(mx.exchange.to_string()),
                    _ => None,
                })
                .collect())
        })
    }
}

/// Whether a failed lookup means the name has no MX record: it does not exist, or it exists
/// without MX records.
fn is_no_records(error: &NetError) -> bool {
    match error {
        NetError::Dns(DnsError::NoRecordsFound(found)) => {
            matches!(
                found.response_code,
                ResponseCode::NXDomain | ResponseCode::NoError
            )
        }
        NetError::Dns(DnsError::ResponseCode(ResponseCode::NXDomain)) => true,
        _ => false,
    }
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<HickoryMxResolver>();
};
