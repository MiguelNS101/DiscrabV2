//! Sleek frameless Lobby / Login view with centered buttons, segmented tabs, Enter-to-join,
//! real DisCrab brand logo, 1-click clipboard invite paste, and favorite rooms.

use crate::icons::{centered_action_button, icon_button, VectorIcon};
use crate::state::{ease_out_cubic, ease_out_quart, DisCrabUiState, LobbyTab, UiAction};
use crate::theme::{with_alpha, ResolvedPalette};
use crossbeam_channel::Sender;
use discrab_core::room::{parse_invite_text, RoomJoinSpec};
use egui::{Color32, CornerRadius, Frame, Margin, RichText, Stroke, Vec2};
use std::time::{SystemTime, UNIX_EPOCH};

pub fn render_lobby(
    ui: &mut egui::Ui,
    state: &mut DisCrabUiState,
    pal: &ResolvedPalette,
    action_tx: &Sender<UiAction>,
    brand_logo: Option<&egui::TextureHandle>,
) {
    let view_t = state.anim.view_t;
    let hero_ease = ease_out_quart((view_t / 0.80).clamp(0.0, 1.0));
    let card_ease = ease_out_quart(((view_t - 0.10) / 0.90).clamp(0.0, 1.0));
    let recent_ease = ease_out_quart(((view_t - 0.18) / 0.82).clamp(0.0, 1.0));

    if hero_ease < 0.999 {
        ui.add_space((1.0 - hero_ease) * 14.0);
    }

    // Brand hero header (clean logo directly on background — no stretched border box)
    ui.scope(|ui| {
        if hero_ease < 0.999 {
            ui.multiply_opacity(hero_ease);
        }
        ui.vertical_centered(|ui| {
            if let Some(tex) = brand_logo {
                ui.add(egui::Image::new((tex.id(), Vec2::splat(58.0))));
                ui.add_space(4.0);
            }
            ui.label(
                RichText::new("DisCrab V2")
                    .strong()
                    .size(21.0)
                    .color(pal.text_primary),
            );
            ui.label(
                RichText::new("Streaming P2P nativo em Rust • Baixa latencia via GPU")
                    .size(11.0)
                    .color(pal.text_muted),
            );
        });
    });

    ui.add_space(10.0 + (1.0 - card_ease) * 8.0);

    // Main Login Card
    ui.scope(|ui| {
        if card_ease < 0.999 {
            ui.multiply_opacity(card_ease);
        }
        Frame::new()
            .fill(pal.bg_secondary)
            .stroke(Stroke::new(1.0, pal.border_subtle))
            .corner_radius(CornerRadius::same(12))
            .inner_margin(Margin::symmetric(14, 12))
            .show(ui, |ui| {
            let card_w = ui.available_width();

            // Nickname
            ui.label(
                RichText::new("SEU APELIDO")
                    .size(10.0)
                    .strong()
                    .color(pal.text_muted),
            );
            ui.add_space(3.0);
            let nick_resp = ui.add_sized(
                Vec2::new(card_w, 28.0),
                egui::TextEdit::singleline(&mut state.config.nickname)
                    .margin(Margin::symmetric(10, 5))
                    .hint_text("Digite seu apelido..."),
            );
            if nick_resp.lost_focus() {
                if state.config.nickname.trim().is_empty() {
                    state.config.nickname = "Jogador_1".to_string();
                }
                let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
            }

            ui.add_space(8.0);

            // 1-Click Paste Invite CTA
            if centered_action_button(
                ui,
                Some(VectorIcon::Link),
                "Colar Convite da Area de Transferencia (Ctrl+V)",
                with_alpha(pal.accent_primary, 24),
                with_alpha(pal.accent_primary, 130),
                pal.accent_primary,
                Vec2::new(card_w, 32.0),
                !state.is_joining,
            )
            .clicked()
            {
                try_paste_invite_from_clipboard(state, action_tx);
            }

            ui.add_space(8.0);

            // Recessed Segmented Tab Selector
            Frame::new()
                .fill(pal.bg_primary)
                .stroke(Stroke::new(1.0, pal.border_subtle))
                .corner_radius(CornerRadius::same(9))
                .inner_margin(Margin::same(3))
                .show(ui, |ui| {
                    let seg_w = (ui.available_width() - 4.0) * 0.5;
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 4.0;
                        let fixed_sel = state.lobby_tab == LobbyTab::FixedRoom;
                        if centered_action_button(
                            ui,
                            None,
                            "Sala Fixa",
                            if fixed_sel {
                                with_alpha(pal.accent_primary, 42)
                            } else {
                                Color32::TRANSPARENT
                            },
                            if fixed_sel {
                                pal.accent_primary
                            } else {
                                Color32::TRANSPARENT
                            },
                            if fixed_sel {
                                pal.text_primary
                            } else {
                                pal.text_muted
                            },
                            Vec2::new(seg_w, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            if state.lobby_tab != LobbyTab::FixedRoom {
                                state.lobby_tab = LobbyTab::FixedRoom;
                                state.anim.trigger_lobby_tab();
                            }
                            state.lobby_error = None;
                        }

                        let ticket_sel = state.lobby_tab == LobbyTab::DirectTicket;
                        if centered_action_button(
                            ui,
                            None,
                            "Ticket / Convite",
                            if ticket_sel {
                                with_alpha(pal.accent_secondary, 42)
                            } else {
                                Color32::TRANSPARENT
                            },
                            if ticket_sel {
                                pal.accent_secondary
                            } else {
                                Color32::TRANSPARENT
                            },
                            if ticket_sel {
                                pal.text_primary
                            } else {
                                pal.text_muted
                            },
                            Vec2::new(seg_w, 28.0),
                            true,
                        )
                        .clicked()
                        {
                            if state.lobby_tab != LobbyTab::DirectTicket {
                                state.lobby_tab = LobbyTab::DirectTicket;
                                state.anim.trigger_lobby_tab();
                            }
                            state.lobby_error = None;
                        }
                    });
                });

            ui.add_space(8.0);

            let tab_ease = ease_out_cubic(state.anim.lobby_tab_t);
            ui.scope(|ui| {
                if tab_ease < 0.999 {
                    ui.multiply_opacity(0.18 + 0.82 * tab_ease);
                    ui.add_space((1.0 - tab_ease) * 6.0);
                }
                match state.lobby_tab {
                LobbyTab::FixedRoom => {
                    ui.label(
                        RichText::new("NOME DA SALA")
                            .size(10.0)
                            .strong()
                            .color(pal.text_muted),
                    );
                    ui.add_space(2.0);
                    let room_resp = ui.add_sized(
                        Vec2::new(card_w, 28.0),
                        egui::TextEdit::singleline(&mut state.room_name_input)
                            .margin(Margin::symmetric(10, 5))
                            .hint_text("Ex: Squad_Noite"),
                    );

                    ui.add_space(6.0);

                    ui.label(
                        RichText::new("SENHA DA SALA (OPCIONAL)")
                            .size(10.0)
                            .strong()
                            .color(pal.text_muted),
                    );
                    ui.add_space(2.0);

                    let mut submit_enter =
                        room_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));

                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        let pass_resp = ui.add_sized(
                            Vec2::new((card_w - 36.0).max(120.0), 28.0),
                            egui::TextEdit::singleline(&mut state.room_password_input)
                                .password(!state.show_password)
                                .margin(Margin::symmetric(10, 5))
                                .hint_text("Senha compartilhada"),
                        );
                        if pass_resp.lost_focus()
                            && ui.input(|i| i.key_pressed(egui::Key::Enter))
                        {
                            submit_enter = true;
                        }
                        if icon_button(
                            ui,
                            if state.show_password {
                                VectorIcon::EyeOff
                            } else {
                                VectorIcon::Eye
                            },
                            if state.show_password {
                                "Ocultar senha"
                            } else {
                                "Mostrar senha"
                            },
                            pal.accent_primary,
                            state.show_password,
                            Vec2::new(30.0, 28.0),
                        )
                        .clicked()
                        {
                            state.show_password = !state.show_password;
                        }
                    });

                    ui.add_space(10.0);

                    let can_join =
                        !state.is_joining && !state.room_name_input.trim().is_empty();

                    if state.is_joining {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Conectando via iroh QUIC...")
                                    .strong()
                                    .color(pal.accent_primary),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if centered_action_button(
                                        ui,
                                        None,
                                        "Cancelar",
                                        with_alpha(pal.danger, 28),
                                        pal.danger,
                                        pal.danger,
                                        Vec2::new(78.0, 28.0),
                                        true,
                                    )
                                    .clicked()
                                    {
                                        state.is_joining = false;
                                        let _ = action_tx.send(UiAction::LeaveRoom);
                                    }
                                },
                            );
                        });
                    } else {
                        let clicked = centered_action_button(
                            ui,
                            Some(VectorIcon::Play),
                            "Entrar ou Criar Sala",
                            if can_join {
                                pal.accent_primary
                            } else {
                                pal.bg_tertiary
                            },
                            if can_join {
                                pal.accent_primary
                            } else {
                                pal.border_subtle
                            },
                            Color32::WHITE,
                            Vec2::new(card_w, 36.0),
                            can_join,
                        )
                        .clicked();

                        if clicked || (submit_enter && can_join) {
                            trigger_join_fixed_room(state, action_tx);
                        }
                    }
                }
                LobbyTab::DirectTicket => {
                    ui.label(
                        RichText::new("COLE O TICKET (DC2_... OU DISCRAB://)")
                            .size(10.0)
                            .strong()
                            .color(pal.text_muted),
                    );
                    ui.add_space(3.0);
                    ui.add(
                        egui::TextEdit::multiline(&mut state.ticket_input)
                            .desired_rows(3)
                            .desired_width(card_w)
                            .margin(Margin::symmetric(10, 6))
                            .hint_text("Cole aqui o texto do convite ou ticket DC2_..."),
                    );

                    ui.add_space(10.0);

                    let can_join =
                        !state.is_joining && !state.ticket_input.trim().is_empty();
                    if state.is_joining {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(
                                RichText::new("Conectando ao peer...")
                                    .strong()
                                    .color(pal.accent_secondary),
                            );
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if centered_action_button(
                                        ui,
                                        None,
                                        "Cancelar",
                                        with_alpha(pal.danger, 28),
                                        pal.danger,
                                        pal.danger,
                                        Vec2::new(78.0, 28.0),
                                        true,
                                    )
                                    .clicked()
                                    {
                                        state.is_joining = false;
                                        let _ = action_tx.send(UiAction::LeaveRoom);
                                    }
                                },
                            );
                        });
                    } else if centered_action_button(
                        ui,
                        Some(VectorIcon::Play),
                        "Conectar via Ticket P2P",
                        if can_join {
                            pal.accent_secondary
                        } else {
                            pal.bg_tertiary
                        },
                        if can_join {
                            pal.accent_secondary
                        } else {
                            pal.border_subtle
                        },
                        Color32::WHITE,
                        Vec2::new(card_w, 36.0),
                        can_join,
                    )
                    .clicked()
                    {
                        let raw = state.ticket_input.clone();
                        trigger_join_ticket_text(state, &raw, action_tx);
                    }
                }
            }
            });

            if let Some(err) = &state.lobby_error {
                ui.add_space(8.0);
                Frame::new()
                    .fill(with_alpha(pal.danger, 28))
                    .stroke(Stroke::new(1.0, with_alpha(pal.danger, 170)))
                    .corner_radius(CornerRadius::same(8))
                    .inner_margin(Margin::symmetric(10, 6))
                    .show(ui, |ui| {
                        ui.label(RichText::new(err).size(11.0).color(pal.danger));
                    });
            }
        });
    });

    // Saved Favorite Rooms (compact, internal scroll only if >2 rooms so window never scrolls)
    if !state.config.saved_rooms.is_empty() {
        ui.add_space(8.0 + (1.0 - recent_ease) * 6.0);
        ui.scope(|ui| {
            if recent_ease < 0.999 {
                ui.multiply_opacity(recent_ease);
            }
            Frame::new()
                .fill(pal.bg_secondary)
                .stroke(Stroke::new(1.0, pal.border_subtle))
                .corner_radius(CornerRadius::same(12))
                .inner_margin(Margin::symmetric(14, 10))
                .show(ui, |ui| {
                ui.label(
                    RichText::new("SALAS RECENTES (1 CLIQUE)")
                        .size(10.0)
                        .strong()
                        .color(pal.text_muted),
                );
                ui.add_space(6.0);

                let mut remove_idx: Option<usize> = None;
                let mut quick_join: Option<(String, String)> = None;
                let row_w = ui.available_width();

                egui::ScrollArea::vertical()
                    .id_salt("lobby_saved_rooms_scroll")
                    .max_height(68.0)
                    .show(ui, |ui| {
                        for (idx, saved) in state.config.saved_rooms.iter().enumerate() {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let label = if saved.password.is_empty() {
                                    format!("{}  (aberta)", saved.room_name)
                                } else {
                                    format!("{}  (com senha)", saved.room_name)
                                };
                                if centered_action_button(
                                    ui,
                                    None,
                                    &label,
                                    pal.bg_tertiary,
                                    pal.border_subtle,
                                    pal.text_primary,
                                    Vec2::new((row_w - 36.0).max(120.0), 28.0),
                                    !state.is_joining,
                                )
                                .clicked()
                                {
                                    quick_join =
                                        Some((saved.room_name.clone(), saved.password.clone()));
                                }
                                if icon_button(
                                    ui,
                                    VectorIcon::Close,
                                    "Remover dos favoritos",
                                    pal.danger,
                                    false,
                                    Vec2::new(28.0, 28.0),
                                )
                                .clicked()
                                {
                                    remove_idx = Some(idx);
                                }
                            });
                            ui.add_space(3.0);
                        }
                    });

                if let Some(idx) = remove_idx {
                    state.config.saved_rooms.remove(idx);
                    let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
                }

                if let Some((name, pass)) = quick_join {
                    state.room_name_input = name;
                    state.room_password_input = pass;
                    trigger_join_fixed_room(state, action_tx);
                }
            });
        });
    }

    ui.add_space(8.0);
    ui.scope(|ui| {
        if recent_ease < 0.999 {
            ui.multiply_opacity(recent_ease);
        }
        ui.vertical_centered(|ui| {
            ui.label(
                RichText::new(format!(
                    "Overlay: {} • Conexao direta QUIC P2P",
                    state.overlay_hotkey.label()
                ))
                .size(10.5)
                .color(pal.text_muted),
            );
        });
    });
}

pub fn try_paste_invite_from_clipboard(
    state: &mut DisCrabUiState,
    action_tx: &Sender<UiAction>,
) {
    let Ok(mut clipboard) = arboard::Clipboard::new() else {
        state.lobby_error = Some("Nao foi possivel acessar a area de transferencia.".into());
        return;
    };
    let Ok(text) = clipboard.get_text() else {
        state.lobby_error = Some("A area de transferencia nao contem texto de convite.".into());
        return;
    };
    trigger_join_ticket_text(state, &text, action_tx);
}

pub fn trigger_join_ticket_text(
    state: &mut DisCrabUiState,
    raw_text: &str,
    action_tx: &Sender<UiAction>,
) {
    let Some(spec) = parse_invite_text(raw_text) else {
        state.lobby_error =
            Some("Convite invalido. Cole um ticket DC2_... ou 'Sala: X | Senha: Y'.".into());
        return;
    };

    ensure_valid_nickname(state);

    let (rname, rpass) = match &spec {
        RoomJoinSpec::Fixed {
            room_name,
            password,
            ..
        } => (room_name.clone(), password.clone()),
        RoomJoinSpec::Ticket(t) => (t.room.clone(), t.pass.clone()),
    };

    state.lobby_error = None;
    state.is_joining = true;
    state.room_name_input = rname.clone();
    state.room_password_input = rpass.clone();
    state.config.last_room_name = rname.clone();
    state.config.last_room_password = rpass.clone();
    state.config.upsert_saved_room(&rname, &rpass, now_unix());
    let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
    let _ = action_tx.send(UiAction::JoinRoom {
        spec,
        nickname: state.config.nickname.trim().to_string(),
    });
}

fn trigger_join_fixed_room(state: &mut DisCrabUiState, action_tx: &Sender<UiAction>) {
    let room_name = state.room_name_input.trim().to_string();
    let password = state.room_password_input.clone();
    if room_name.is_empty() {
        state.lobby_error = Some("Informe o nome da sala.".into());
        return;
    }
    ensure_valid_nickname(state);

    state.lobby_error = None;
    state.is_joining = true;
    state.config.last_room_name = room_name.clone();
    state.config.last_room_password = password.clone();
    state
        .config
        .upsert_saved_room(&room_name, &password, now_unix());
    let _ = action_tx.send(UiAction::SaveConfig(state.config.clone()));
    let _ = action_tx.send(UiAction::JoinRoom {
        spec: RoomJoinSpec::Fixed {
            room_name,
            password,
            bootstrap_nodes: Vec::new(),
        },
        nickname: state.config.nickname.trim().to_string(),
    });
}

fn ensure_valid_nickname(state: &mut DisCrabUiState) {
    if state.config.nickname.trim().is_empty() {
        state.config.nickname = "Jogador_1".to_string();
    }
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
