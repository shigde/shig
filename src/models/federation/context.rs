use super::actors::LocalActor;
use crate::db::DbPool;

#[derive(Clone)]
pub struct FederationContext {
    pub local: LocalActor,
    pub pool: DbPool,
}

#[cfg(test)]
pub fn unused_test_pool() -> DbPool {
    use diesel::r2d2::{ConnectionManager, Pool};
    Pool::builder()
        .min_idle(Some(0))
        .build_unchecked(ConnectionManager::new(
            "postgres://localhost:1/unused_federation_test",
        ))
}
