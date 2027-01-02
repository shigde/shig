// @generated automatically by Diesel CLI.

use crate::db::schema_views::active_users;

diesel::table! {
    actor_images (id) {
        id -> Int4,
        #[max_length = 255]
        filename -> Varchar,
        height -> Nullable<Int4>,
        width -> Nullable<Int4>,
        #[max_length = 255]
        file_url -> Nullable<Varchar>,
        on_disk -> Bool,
        #[max_length = 40]
        image_type -> Varchar,
        actor_id -> Int4,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    actors (id) {
        id -> Int4,
        #[max_length = 255]
        preferred_username -> Varchar,
        #[max_length = 40]
        actor_type -> Varchar,
        #[max_length = 2000]
        actor_iri -> Varchar,
        #[max_length = 5000]
        public_key -> Nullable<Varchar>,
        #[max_length = 5000]
        private_key -> Nullable<Varchar>,
        #[max_length = 2000]
        following_iri -> Nullable<Varchar>,
        #[max_length = 2000]
        followers_iri -> Nullable<Varchar>,
        #[max_length = 2000]
        inbox_iri -> Nullable<Varchar>,
        #[max_length = 2000]
        outbox_iri -> Nullable<Varchar>,
        #[max_length = 2000]
        shared_inbox_iri -> Nullable<Varchar>,
        instance_id -> Nullable<Int4>,
        remote_created_at -> Nullable<Timestamp>,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    channel_friends (id) {
        id -> Int4,
        user_id -> Int4,
        channel_id -> Int4,
        friend_role_id -> Int4,
        active -> Bool,
        accepted -> Bool,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    channels (id) {
        id -> Int4,
        #[max_length = 255]
        uuid -> Varchar,
        user_id -> Int4,
        actor_id -> Int4,
        name -> Varchar,
        description -> Nullable<Text>,
        support -> Nullable<Text>,
        public -> Bool,
        created_at -> Timestamp,
        updated_at -> Timestamp,
        display_name -> Varchar,
    }
}

diesel::table! {
    device_grants (device_uuid) {
        device_uuid -> Uuid,
        stream_id -> Int4,
        invite_hash -> Nullable<Text>,
        session_hash -> Nullable<Text>,
        expires_at -> Timestamptz,
    }
}

diesel::table! {
    devices (uuid) {
        uuid -> Uuid,
        owner_user_id -> Int4,
        slot -> Int2,
        #[max_length = 255]
        name -> Varchar,
        active -> Bool,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    friend_roles (id) {
        id -> Int4,
        #[max_length = 40]
        name -> Varchar,
    }
}

diesel::table! {
    instances (id) {
        id -> Int4,
        actor_id -> Int4,
        is_home -> Bool,
        #[max_length = 255]
        domain -> Varchar,
        tls -> Bool,
        #[max_length = 500]
        token -> Nullable<Varchar>,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    lobbies (id) {
        id -> Int4,
        #[max_length = 255]
        uuid -> Varchar,
        user_id -> Int4,
        channel_id -> Int4,
        stream_id -> Nullable<Int4>,
        is_open -> Bool,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    stream_friends (id) {
        id -> Int4,
        user_id -> Int4,
        stream_id -> Int4,
        active -> Bool,
        accepted -> Bool,
        friend_role_id -> Int4,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    stream_meta_data (id) {
        id -> Int4,
        stream_id -> Int4,
        is_shig -> Bool,
        #[max_length = 255]
        stream_key -> Varchar,
        #[max_length = 255]
        url -> Varchar,
        protocol -> Int4,
        permanent_live -> Bool,
        save_replay -> Bool,
        latency_mode -> Int4,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    stream_participants (id) {
        id -> Int4,
        stream_id -> Int4,
        user_id -> Int4,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    stream_thumbnails (id) {
        id -> Int4,
        #[max_length = 255]
        filename -> Varchar,
        height -> Nullable<Int4>,
        width -> Nullable<Int4>,
        #[max_length = 255]
        file_url -> Nullable<Varchar>,
        on_disk -> Bool,
        stream_id -> Int4,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    streams (id) {
        id -> Int4,
        #[max_length = 255]
        uuid -> Varchar,
        user_id -> Int4,
        channel_id -> Int4,
        title -> Varchar,
        description -> Nullable<Text>,
        support -> Nullable<Text>,
        date -> Timestamp,
        start_time -> Nullable<Timestamp>,
        end_time -> Nullable<Timestamp>,
        licence -> Int4,
        is_repeating -> Bool,
        repeat -> Nullable<Int4>,
        is_public -> Bool,
        is_live -> Bool,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    user_roles (id) {
        id -> Int4,
        #[max_length = 40]
        name -> Varchar,
    }
}

diesel::table! {
    users (id) {
        id -> Int4,
        name -> Citext,
        #[max_length = 255]
        email -> Varchar,
        #[max_length = 255]
        user_uuid -> Varchar,
        user_role_id -> Int4,
        #[max_length = 255]
        password -> Varchar,
        active -> Bool,
        actor_id -> Int4,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    verification_tokens (id) {
        id -> Int4,
        user_id -> Int4,
        #[max_length = 255]
        kind -> Varchar,
        #[max_length = 255]
        token -> Varchar,
        verified -> Bool,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}

diesel::table! {
    messages (id) {
        id -> Varchar,
        recipient_id -> Int4,
        stream_id -> Nullable<Int4>,
        event_key -> Text,
        title -> Text,
        body -> Text,
        created_at -> Timestamptz,
        read_at -> Nullable<Timestamptz>,
    }
}

diesel::table! {
    notifications (id) {
        id -> Varchar,
        recipient_id -> Int4,
        stream_id -> Nullable<Int4>,
        action_path -> Nullable<Text>,
        event_key -> Text,
        title -> Text,
        body -> Text,
        created_at -> Timestamptz,
        read_at -> Nullable<Timestamptz>,
    }
}

diesel::table! {
    notification_stream_state (stream_id) {
        stream_id -> Int4,
        live -> Bool,
    }
}

diesel::table! {
    stream_likes (id) {
        id -> Int4,
        stream_id -> Int4,
        user_id -> Int4,
        created_at -> Timestamp,
    }
}

diesel::table! {
    recorded_video_likes (id) {
        id -> Int4,
        recorded_video_id -> Int4,
        user_id -> Int4,
        created_at -> Timestamp,
    }
}

diesel::table! {
    user_stream_settings (user_id) {
        user_id -> Int4,
        settings -> Jsonb,
        updated_at -> Timestamp,
    }
}

diesel::joinable!(messages -> users (recipient_id));
diesel::joinable!(messages -> streams (stream_id));
diesel::joinable!(notifications -> users (recipient_id));
diesel::joinable!(notifications -> streams (stream_id));
diesel::joinable!(notification_stream_state -> streams (stream_id));
diesel::joinable!(stream_likes -> streams (stream_id));
diesel::joinable!(stream_likes -> users (user_id));
diesel::joinable!(recorded_video_likes -> recorded_videos (recorded_video_id));
diesel::joinable!(recorded_video_likes -> users (user_id));
diesel::joinable!(user_stream_settings -> users (user_id));
diesel::joinable!(actor_images -> actors (actor_id));
diesel::joinable!(channel_friends -> channels (channel_id));
diesel::joinable!(channel_friends -> friend_roles (friend_role_id));
diesel::joinable!(channel_friends -> users (user_id));
diesel::joinable!(channels -> actors (actor_id));
diesel::joinable!(channels -> users (user_id));
diesel::joinable!(devices -> users (owner_user_id));
diesel::joinable!(device_grants -> devices (device_uuid));
diesel::joinable!(device_grants -> streams (stream_id));
diesel::joinable!(instances -> actors (actor_id));
diesel::joinable!(lobbies -> channels (channel_id));
diesel::joinable!(lobbies -> streams (stream_id));
diesel::joinable!(lobbies -> users (user_id));
diesel::joinable!(stream_friends -> friend_roles (friend_role_id));
diesel::joinable!(stream_friends -> streams (stream_id));
diesel::joinable!(stream_friends -> users (user_id));
diesel::joinable!(stream_meta_data -> streams (stream_id));
diesel::joinable!(stream_participants -> streams (stream_id));
diesel::joinable!(stream_participants -> users (user_id));
diesel::joinable!(stream_thumbnails -> streams (stream_id));
diesel::joinable!(streams -> channels (channel_id));
diesel::joinable!(streams -> users (user_id));
diesel::joinable!(users -> actors (actor_id));
diesel::joinable!(users -> user_roles (user_role_id));
diesel::joinable!(verification_tokens -> users (user_id));

diesel::table! {
    federation_following (local_actor_id, remote_actor) {
        local_actor_id -> Int4,
        remote_actor -> Text,
        activity_id -> Text,
        inbox -> Text,
        name -> Text,
        domain -> Text,
        status -> Text,
        attempts -> Int4,
        next_attempt_at -> Nullable<Timestamptz>,
        instance_verified -> Bool,
    }
}

diesel::joinable!(federation_following -> actors (local_actor_id));

diesel::allow_tables_to_appear_in_same_query!(
    recorded_videos,
    messages,
    notifications,
    notification_stream_state,
    stream_likes,
    recorded_video_likes,
    user_stream_settings,
    actor_images,
    actors,
    channel_friends,
    channels,
    devices,
    device_grants,
    federation_following,
    friend_roles,
    instances,
    lobbies,
    stream_friends,
    stream_meta_data,
    stream_participants,
    stream_thumbnails,
    streams,
    user_roles,
    users,
    verification_tokens,
    active_users,
);

diesel::table! {
    recorded_videos (id) {
        id -> Int4,
        uuid -> Varchar,
        source_stream_id -> Nullable<Int4>,
        source_stream_uuid -> Varchar,
        user_id -> Int4,
        channel_id -> Int4,
        title -> Varchar,
        description -> Text,
        support -> Text,
        thumbnail -> Varchar,
        licence -> Int4,
        is_public -> Bool,
        published_at -> Nullable<Timestamp>,
        status -> Varchar,
        duration_ms -> Int8,
        view_count -> Int8,
        archive_prefix -> Nullable<Varchar>,
        error -> Nullable<Text>,
        started_at -> Nullable<Timestamp>,
        ended_at -> Nullable<Timestamp>,
        created_at -> Timestamp,
        updated_at -> Timestamp,
    }
}
diesel::joinable!(recorded_videos -> streams (source_stream_id));
diesel::joinable!(recorded_videos -> users (user_id));
diesel::joinable!(recorded_videos -> channels (channel_id));
