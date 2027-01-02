pub mod claim;
pub mod delete;
pub mod insert;
pub mod read;
pub mod relationships;
pub mod update;

use crate::db::{actors::Actor, schema::federation_following};
use chrono::{DateTime, Utc};
use diesel::prelude::*;

#[derive(Queryable, QueryableByName, Identifiable, Selectable, Associations)]
#[diesel(table_name = federation_following)]
#[diesel(primary_key(local_actor_id, remote_actor))]
#[diesel(belongs_to(Actor, foreign_key = local_actor_id))]
#[diesel(check_for_backend(diesel::pg::Pg))]
pub struct Following {
    pub local_actor_id: i32,
    pub remote_actor: String,
    pub activity_id: String,
    pub inbox: String,
    pub name: String,
    pub domain: String,
    pub status: String,
    pub attempts: i32,
    pub next_attempt_at: Option<DateTime<Utc>>,
    pub instance_verified: bool,
}

pub mod actions;
