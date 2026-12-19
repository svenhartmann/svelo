//! Table readers of tickets 10-15 and 20; each ticket fills its own module.
#[path = "support/service_support.rs"]
mod support;

#[path = "service_readers/access_gophp.rs"]
mod access_gophp;
#[path = "service_readers/access_script.rs"]
mod access_script;
#[path = "service_readers/declared.rs"]
mod declared;
#[path = "service_readers/django.rs"]
mod django;
#[path = "service_readers/gorm.rs"]
mod gorm;
#[path = "service_readers/liquibase.rs"]
mod liquibase;
#[path = "service_readers/php.rs"]
mod php;
#[path = "service_readers/ruby.rs"]
mod ruby;
#[path = "service_readers/yaml_limit.rs"]
mod yaml_limit;
