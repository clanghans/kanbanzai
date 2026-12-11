//! One module per tab. Each exposes the same surface, called by `App`:
//! `State` (Default), `Request`, `Response`, `Edit`, `execute`, and
//! `on_activate`, `on_key`, `on_response`, `on_edited`, `draw`, `hint`, `help`.
pub mod board;
pub mod pull_requests;
pub mod work_items;
