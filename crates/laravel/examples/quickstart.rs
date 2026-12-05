//! Quick start: the README shows this program, and CI builds it. It needs a request to run, so
//! here it only puts the application together.

use laravel::validation::Valid;
use laravel_rust_disposable_domains::{DisposableDomainsServiceProvider, Indisposable};

#[laravel::input]
#[validate(anyone)]
struct Signup {
    #[validate(required, email, Indisposable::new())]
    email: String,
}

/// `POST /signup`: the handler runs once the address passed every rule.
async fn signup(Valid(form): Valid<Signup>) -> String {
    format!("signed up {}", form.email)
}

fn main() {
    let _application = laravel::Application::configure()
        .with_providers(|providers| {
            providers.add(DisposableDomainsServiceProvider::new());
        })
        .with_routing(|routing, _| {
            routing.web(|route| {
                route.post("/signup", signup);
            });
        });
}
