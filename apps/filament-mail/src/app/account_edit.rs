//! Editing an existing account: its address, servers, password and sender name.

use super::*;

impl MailApp {
    /// Opens the account form filled in with `account_id`'s settings.
    pub(super) fn open_edit_account(&mut self, account_id: String, cx: &mut Context<Self>) {
        let Some(cfg) = self.config.accounts.iter().find(|a| a.id == account_id).cloned() else {
            return;
        };
        if !self.yield_compose(cx) {
            return;
        }
        self.palette_open = false;
        self.about_open = false;
        self.close_settings();
        self.add_account_open = true;
        self.add_connecting = false;
        self.add_error = None;
        self.add_oauth_url = None;
        self.apply_add_preset(cfg.provider);
        self.add_editing = Some(account_id);
        self.add_email.set_text(cfg.email.clone());
        self.add_password.clear();
        self.add_client_id.clear();
        self.add_display_name.set_text(cfg.display_name.clone().unwrap_or_default());
        self.add_imap_host.set_text(cfg.imap_host.clone());
        self.add_smtp_host.set_text(cfg.smtp_host.clone());
        self.add_imap_port = cfg.imap_port;
        self.add_smtp_port = cfg.smtp_port;
        // The servers are the person's now; a look-up must not replace them.
        self.add_looked_up_email = Some(cfg.email);
        self.active_input = if cfg.provider.oauth_only() {
            ActiveInput::AddImapHost
        } else {
            ActiveInput::AddPassword
        };
        cx.notify();
    }

    /// Checks the edited settings by signing in, then saves them.
    pub(super) fn submit_edit_account(&mut self, cx: &mut Context<Self>) {
        let Some(account_id) = self.add_editing.clone() else {
            return;
        };
        let Some(mut cfg) = self.config.accounts.iter().find(|a| a.id == account_id).cloned() else {
            return;
        };
        let email = self.add_email.as_str().trim().to_string();
        let imap = split_host_port(self.add_imap_host.as_str(), self.add_imap_port);
        let smtp = split_host_port(self.add_smtp_host.as_str(), self.add_smtp_port);
        let (Some((imap_host, imap_port)), Some((smtp_host, smtp_port))) = (imap, smtp) else {
            self.add_error = Some("Fill in the IMAP and SMTP servers.".to_string());
            cx.notify();
            return;
        };
        if email.is_empty() {
            self.add_error = Some("Fill in the email address.".to_string());
            cx.notify();
            return;
        }
        let new_password = (!cfg.provider.oauth_only() && !self.add_password.as_str().is_empty())
            .then(|| self.add_password.as_str().to_string());
        let display_name = self.add_display_name.as_str().trim().to_string();

        // A password account that signed in with its address keeps doing so.
        if let AuthConfig::Password { username } = &mut cfg.auth
            && username.eq_ignore_ascii_case(&cfg.email)
        {
            *username = email.clone();
        }
        cfg.email = email;
        cfg.imap_host = imap_host;
        cfg.imap_port = imap_port;
        cfg.smtp_host = smtp_host;
        cfg.smtp_port = smtp_port;
        cfg.display_name = (!display_name.is_empty()).then_some(display_name);

        // An OAuth account whose token is gone or refused needs the browser
        // sign-in, not a check of the token it no longer has.
        if cfg.provider.oauth_only() && self.account_needs_sign_in(&cfg.id) {
            self.add_account_open = false;
            self.add_editing = None;
            self.active_input = ActiveInput::None;
            self.start_oauth_reauth(cfg, cx);
            return;
        }

        self.add_connecting = true;
        self.add_error = None;
        self.set_status(format!("Checking {}…", cfg.email));
        cx.notify();

        let check = cfg.clone();
        let job = run_blocking("account-check", move || {
            let secret = match &new_password {
                Some(password) => password.clone(),
                None => oauth::load_session_secret(&check).map_err(|e| e.to_string())?,
            };
            imap_smtp::test_account_connection(&check, &secret).map_err(|e| format!("{e:#}"))?;
            if let Some(password) = &new_password {
                secrets::store_password(&check.id, password).map_err(|e| format!("{e:#}"))?;
            }
            Ok::<(), String>(())
        });
        cx.spawn(async move |this, cx| {
            let res = job.await.and_then(|r| r);
            let _ = this.update(cx, |app, cx| {
                app.add_connecting = false;
                match res {
                    Ok(()) => {
                        if let Some(slot) = app.config.accounts.iter_mut().find(|a| a.id == cfg.id) {
                            *slot = cfg.clone();
                        }
                        let save_err = app.config.save().err();
                        // Workers and watchers hold the old settings.
                        app.imap_workers.borrow_mut().remove(&cfg.id);
                        app.inbox_watchers.remove(&cfg.id);
                        app.store.accounts = build_accounts_from_config(&app.config);
                        app.add_account_open = false;
                        app.add_editing = None;
                        app.add_password.clear();
                        app.active_input = ActiveInput::None;
                        app.ensure_inbox_watchers();
                        app.set_status("Account settings saved");
                        app.trigger_sync(cx);
                        if let Some(err) = save_err {
                            app.set_error(format!("Settings changed for this session only: {err:#}"));
                        }
                    }
                    Err(err) => {
                        app.add_error = Some(err);
                        app.add_account_scroll.set_offset(point(px(0.0), px(0.0)));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }
}
