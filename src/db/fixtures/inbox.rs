use crate::db::{
    actors,
    error::DbResult,
    federation::{following, inbox::follow},
    inbox::notification,
    instances::read::{exists_home_instance, find_home_instance},
    lock_transaction,
};
use diesel::{Connection, PgConnection};

const EVENT: &str = "shig-inbox-fixture:notification";

#[derive(Clone, Copy, clap::ValueEnum)]
pub enum Mode {
    Seed,
    Clear,
    Reset,
}

struct InstanceFixture {
    name: &'static str,
    domain: &'static str,
    incoming: Option<&'static str>,
    outgoing: Option<&'static str>,
}

impl InstanceFixture {
    fn actor(&self) -> String {
        format!("https://{}/actor", self.domain)
    }
    fn inbox(&self) -> String {
        format!("https://{}/inbox", self.domain)
    }
    fn incoming_id(&self) -> String {
        format!("https://{}/activities/shig-inbox-fixture", self.domain)
    }
    fn outgoing_id(&self) -> String {
        format!(
            "https://shig-inbox-fixture.test/activities/follow/{}",
            self.domain
        )
    }
}

const INSTANCES: &[InstanceFixture] = &[
    InstanceFixture {
        name: "Local Studio",
        domain: "studio.shig-inbox-fixture.test",
        incoming: Some("accepted"),
        outgoing: None,
    },
    InstanceFixture {
        name: "Live Hub",
        domain: "live.shig-inbox-fixture.test",
        incoming: None,
        outgoing: Some("accepted"),
    },
    InstanceFixture {
        name: "Sports Network",
        domain: "sports.shig-inbox-fixture.test",
        incoming: Some("accepted"),
        outgoing: Some("accepted"),
    },
    InstanceFixture {
        name: "Open Video",
        domain: "video.shig-inbox-fixture.test",
        incoming: Some("pending"),
        outgoing: None,
    },
    InstanceFixture {
        name: "Community TV",
        domain: "tv.shig-inbox-fixture.test",
        incoming: Some("pending"),
        outgoing: None,
    },
    InstanceFixture {
        name: "Independent Streams",
        domain: "indie.shig-inbox-fixture.test",
        incoming: None,
        outgoing: Some("pending"),
    },
];

pub fn apply(conn: &mut PgConnection, mode: Mode) -> DbResult<()> {
    conn.transaction(|conn| {
        lock_transaction(conn, 593019713)?;
        if matches!(mode, Mode::Clear | Mode::Reset) {
            clear(conn)?;
        }
        if matches!(mode, Mode::Seed | Mode::Reset) {
            seed(conn)?;
        }
        Ok(())
    })
}

fn seed(conn: &mut PgConnection) -> DbResult<()> {
    let home = find_home_instance(conn)?;
    for fixture in INSTANCES {
        let actor_iri = fixture.actor();
        let inbox = fixture.inbox();
        if let Some(status) = fixture.incoming {
            let actor_id =
                actors::create::ensure_remote_application(conn, fixture.name, &actor_iri, &inbox)?;
            let activity = fixture.incoming_id();
            follow::insert::insert_pending(conn, &activity, actor_id, home.actor_id, &inbox)?;
            if status == "accepted" {
                follow::update::accept_without_response(conn, &activity, home.actor_id)?;
            }
        }
        if let Some(status) = fixture.outgoing {
            following::insert::insert_without_delivery(
                conn,
                following::insert::UnscheduledFollow {
                    local_actor_id: home.actor_id,
                    remote_actor: &actor_iri,
                    activity_id: &fixture.outgoing_id(),
                    inbox: &inbox,
                    name: fixture.name,
                    domain: fixture.domain,
                    status,
                },
            )?;
        }
    }
    notification::create::insert_for_active_admins(
        conn,
        EVENT,
        0,
        EVENT,
        "Test notification",
        "This notification was added by the local Shig fixtures.",
        "/messages",
    )
}

fn clear(conn: &mut PgConnection) -> DbResult<()> {
    let home = if exists_home_instance(conn)? {
        Some(find_home_instance(conn)?)
    } else {
        None
    };
    for fixture in INSTANCES {
        if let Some(home) = &home {
            following::actions::delete::unblock(conn, home.actor_id, fixture.domain)?;
        }
        if fixture.incoming.is_some() {
            follow::delete::by_activity(conn, &fixture.incoming_id())?;
            actors::delete::delete_remote_application(conn, &fixture.actor(), &fixture.inbox())?;
        }
        if fixture.outgoing.is_some() {
            following::delete::by_activity(conn, &fixture.outgoing_id())?;
        }
    }
    notification::delete::by_event(conn, EVENT)
}
