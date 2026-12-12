//! The validation rule. PHP: `Propaganistas\LaravelDisposableEmail\Validation\Indisposable`, the
//! `indisposable` string rule and its `mx` parameter.

use laravel::validation::{Field, Rule, RuleError, ValidationRule};

use laravel_rust_disposable_domains_core::{
    DisposableDomains, MAX_DOMAIN_INPUT, email_domain, normalize_domain,
};

/// Rejects an email address on a disposable email service. PHP's `Indisposable` rule object, the
/// `indisposable` string rule, and `indisposable:mx` for [`Indisposable::with_mx`].
///
/// ```
/// use laravel::prelude::*;
/// use laravel_rust_disposable_domains::Indisposable;
///
/// #[laravel::input]
/// #[validate(anyone)]
/// struct Signup {
///     #[validate(required, email, Indisposable::new())]
///     email: String,
///     #[validate(email, Indisposable::with_mx())]
///     work_email: Option<String>,
/// }
/// ```
///
/// As in PHP, the value must first pass the `email` rule: a value that is not an email address
/// fails with that rule's message and the list is not checked, so the rule needs no `email` of its
/// own next to it. The rule never passes an address it cannot judge: when the `email` rule
/// accepts an address whose domain the service cannot read as a DNS name, the address fails with
/// the `email` rule's message. PHP passes such an address.
///
/// A disposable address fails with [`Indisposable::MESSAGE`], the text PHP's `UPGRADING.md` tells
/// applications to add to `validation.php`; [`Indisposable::message`] replaces it. PHP relies on
/// the `validation.indisposable` translation, which has no default.
///
/// The rule is not implicit: a missing field, a blank string and `null` on a nullable field pass,
/// as they do for PHP's rule object. Add `required` when the field must have a value.
///
/// With [`Indisposable::with_mx`], an address whose domain is not on the list is also rejected
/// when one of its mail exchangers is. That performs a DNS lookup during validation. Without the
/// `mx` feature and without a resolver on the provider, it fails with an error that says so.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Indisposable {
    inspect_mx_records: bool,
    message: Option<&'static str>,
}

impl Indisposable {
    /// The message a disposable address fails with when [`Indisposable::message`] sets none.
    pub const MESSAGE: &'static str = "Disposable email addresses are not allowed.";

    /// The rule as PHP's `new Indisposable`: the list only, no DNS lookup.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Also rejects the address when one of its domain's mail exchangers is on the list. PHP's
    /// `(new Indisposable)->inspectMxRecords()` and `indisposable:mx`.
    #[must_use]
    pub fn with_mx() -> Self {
        Self {
            inspect_mx_records: true,
            ..Self::default()
        }
    }

    /// An alias of [`Indisposable::with_mx`], PHP's method name.
    #[must_use]
    pub fn inspect_mx_records(self) -> Self {
        Self {
            inspect_mx_records: true,
            ..self
        }
    }

    /// Fails a disposable address with `message` instead of [`Indisposable::MESSAGE`]. PHP: the
    /// `validation.indisposable` translation. The message of the `email` check stays its own.
    #[must_use]
    pub fn message(self, message: &'static str) -> Self {
        Self {
            message: Some(message),
            ..self
        }
    }

    /// Whether the rule also checks the address's mail exchangers.
    #[must_use]
    pub fn inspects_mx_records(&self) -> bool {
        self.inspect_mx_records
    }
}

impl From<Indisposable> for Rule {
    fn from(rule: Indisposable) -> Self {
        Rule::custom(rule)
    }
}

// Match the framework's email rule for the stricter length and DNS-name checks below.
const INVALID_EMAIL: &str = "The :attribute field must be a valid email address.";

impl ValidationRule for Indisposable {
    async fn validate(&self, field: &Field<'_>) -> Result<(), RuleError> {
        // Bound the domain before the framework's email rule runs IDNA on it.
        let text = field.value.and_then(|value| value.as_str());
        if text.is_some_and(address_is_oversized) {
            return Err(field.reject(INVALID_EMAIL));
        }
        // PHP runs Laravel's `email` rule first and shows its message.
        Rule::email().validate(field).await?;
        let Some(value) = field.value.and_then(|value| value.as_str()) else {
            return Ok(());
        };
        if !email_domain(value).is_some_and(|domain| normalize_domain(domain).is_some()) {
            return Err(field.reject(INVALID_EMAIL));
        }
        let domains = laravel::resolve::<DisposableDomains>().await?;
        let disposable = if self.inspect_mx_records {
            domains.is_disposable_with_mx(value).await?
        } else {
            domains.is_disposable(value)
        };
        if disposable {
            return Err(field.reject(self.message.unwrap_or(Self::MESSAGE)));
        }
        Ok(())
    }
}

fn address_is_oversized(value: &str) -> bool {
    value.len() > MAX_DOMAIN_INPUT + 65
        || email_domain(value).is_some_and(|domain| domain.len() > MAX_DOMAIN_INPUT)
}

#[cfg(test)]
mod tests {
    use super::{MAX_DOMAIN_INPUT, address_is_oversized};

    #[test]
    fn checks_the_domain_after_the_last_at_before_email_validation() {
        let domain = format!("{}.org", "a".repeat(MAX_DOMAIN_INPUT - 4));
        assert!(!address_is_oversized(&format!(r#""a@b"@{domain}"#)));
        assert!(address_is_oversized(&format!("a@{domain}a")));
    }
}
