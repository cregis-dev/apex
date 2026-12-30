//! The `/admin/*` surface: CRUD over the runtime config, one module per
//! entity. All config writes funnel through `super::config_store::commit_config`.
//! `admins` is the exception: control-plane administrators live in SQLite, not
//! in `config.json`, and those endpoints accept passkey sessions only.

mod admins;
mod api_keys;
mod channel_test;
mod channels;
mod limit_policies;
mod routers;
mod teams;

pub(crate) use admins::invite_link;
pub(super) use admins::{
    handle_admin_create_invite, handle_admin_delete_admin, handle_admin_list_admins,
    handle_admin_list_invites, handle_admin_revoke_invite,
};

pub(super) use api_keys::{
    handle_admin_channels_api_keys, handle_admin_team_reveal_api_key, handle_admin_teams_api_keys,
};
pub(super) use channel_test::{handle_admin_channel_models, handle_admin_channel_test};
pub(super) use channels::{
    handle_admin_channels, handle_admin_create_channel, handle_admin_delete_channel,
    handle_admin_update_channel,
};
pub(super) use limit_policies::{
    handle_admin_create_limit_policy, handle_admin_delete_limit_policy,
    handle_admin_init_limit_templates, handle_admin_list_limit_policies,
    handle_admin_simulate_limit_policy, handle_admin_update_limit_bindings,
    handle_admin_update_limit_policy,
};
pub(super) use routers::{
    handle_admin_create_router, handle_admin_delete_router, handle_admin_routers,
    handle_admin_update_router,
};
pub(super) use teams::{
    handle_admin_create_team, handle_admin_delete_team, handle_admin_reset_team_api_key,
    handle_admin_teams, handle_admin_update_team,
};
