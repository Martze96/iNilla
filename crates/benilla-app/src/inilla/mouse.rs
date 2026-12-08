//! **The virtual mouse**: touch gestures and the controller's cursor mode speak mouse to the game,
//! because the game — the stock FrameXML interface, the world click-to-target, mouse-look — is
//! written for one. Operations are turned into the very messages winit's mouse would have produced
//! (`CursorMoved`, `MouseButtonInput`, `MouseMotion`, `MouseWheel`) and the window's cursor
//! position is set, all before Bevy's input systems run, so every reader in benilla sees an
//! ordinary mouse. Each message but the motion goes out twice, as winit hands one over: typed, for
//! Bevy's input state (`ButtonInput<MouseButton>`), and on the window's ordered stream
//! (`WindowEvent`), the input records benilla dispatches — the stock interface's clicks, the wheel
//! and the world click read that stream alone, so a press off it would hover and never click.
//!
//! **One frame between a move and a button.** benilla computes what is under the cursor (the UI
//! hover, the world pick) from the cursor position, and a click acts on that answer. A move and a
//! press in the same frame could act on the previous frame's answer, so a press waits one frame
//! after a move, and a release one frame after its press: a tap is `move · press · release` over
//! three frames (~50 ms), which also gives every "pressed this frame" reader its own frame.

use std::collections::VecDeque;

use bevy::input::mouse::{MouseButtonInput, MouseMotion, MouseScrollUnit, MouseWheel};
use bevy::input::ButtonState;
use bevy::math::DVec2;
use bevy::prelude::*;
use bevy::window::{CursorLeft, CursorMoved, PrimaryWindow, WindowEvent};

use inilla_core::touch::{MouseButton as KButton, MouseOp};

#[derive(Resource, Default)]
pub(crate) struct VirtualMouse {
    queue: VecDeque<MouseOp>,
    /// Where the cursor is (logical points), when there is one.
    pub(crate) pos: Option<Vec2>,
    pub(crate) left: bool,
    pub(crate) right: bool,
}

impl VirtualMouse {
    pub(crate) fn push(&mut self, op: MouseOp) {
        self.queue.push_back(op);
    }

    pub(crate) fn extend(&mut self, ops: impl IntoIterator<Item = MouseOp>) {
        self.queue.extend(ops);
    }

    /// Release anything held and forget the queue (focus lost, HUD off).
    pub(crate) fn reset(&mut self) {
        self.queue.clear();
        if self.left {
            self.queue.push_back(MouseOp::Up(KButton::Left));
        }
        if self.right {
            self.queue.push_back(MouseOp::Up(KButton::Right));
        }
    }
}

fn button(b: KButton) -> MouseButton {
    match b {
        KButton::Left => MouseButton::Left,
        KButton::Right => MouseButton::Right,
    }
}

/// Drain as much of the queue as this frame may carry. Runs in `PreUpdate` before
/// `InputSystems`.
pub(crate) fn apply(
    mut vm: ResMut<VirtualMouse>,
    mut windows: Query<(Entity, &mut Window), With<PrimaryWindow>>,
    mut buttons: MessageWriter<MouseButtonInput>,
    mut motion: MessageWriter<MouseMotion>,
    mut wheel: MessageWriter<MouseWheel>,
    mut moved: MessageWriter<CursorMoved>,
    mut left_window: MessageWriter<CursorLeft>,
    mut stream: MessageWriter<WindowEvent>,
) {
    let Ok((window_entity, mut window)) = windows.single_mut() else {
        return;
    };
    let scale = window.resolution.scale_factor() as f64;
    let mut moved_this_frame = false;
    let mut clicked_this_frame = false;
    while let Some(op) = vm.queue.front().copied() {
        match op {
            MouseOp::MoveTo(p) => {
                if clicked_this_frame {
                    break;
                }
                let p = Vec2::new(p[0], p[1]);
                let delta = vm.pos.map(|old| p - old);
                if vm.pos != Some(p) {
                    window.set_physical_cursor_position(Some(DVec2::new(
                        f64::from(p.x) * scale,
                        f64::from(p.y) * scale,
                    )));
                    let ev = CursorMoved {
                        window: window_entity,
                        position: p,
                        delta,
                    };
                    moved.write(ev.clone());
                    stream.write(WindowEvent::CursorMoved(ev));
                    vm.pos = Some(p);
                    moved_this_frame = true;
                }
            }
            MouseOp::Down(b) | MouseOp::Up(b) => {
                if moved_this_frame || clicked_this_frame {
                    break;
                }
                let down = matches!(op, MouseOp::Down(_));
                let held = match b {
                    KButton::Left => &mut vm.left,
                    KButton::Right => &mut vm.right,
                };
                if *held != down {
                    *held = down;
                    let ev = MouseButtonInput {
                        button: button(b),
                        state: if down {
                            ButtonState::Pressed
                        } else {
                            ButtonState::Released
                        },
                        window: window_entity,
                    };
                    buttons.write(ev);
                    stream.write(WindowEvent::MouseButtonInput(ev));
                    clicked_this_frame = true;
                }
            }
            MouseOp::Motion(d) => {
                if clicked_this_frame && !(vm.left || vm.right) {
                    break;
                }
                motion.write(MouseMotion {
                    delta: Vec2::new(d[0], d[1]),
                });
            }
            MouseOp::Wheel(n) => {
                let ev = MouseWheel {
                    unit: MouseScrollUnit::Line,
                    x: 0.0,
                    y: n,
                    window: window_entity,
                };
                wheel.write(ev);
                stream.write(WindowEvent::MouseWheel(ev));
            }
            MouseOp::Leave => {
                if vm.left || vm.right || clicked_this_frame {
                    // Never leave with a button held: let the release land first.
                    if vm.left || vm.right {
                        vm.queue.pop_front();
                        vm.queue.push_front(MouseOp::Leave);
                        let pending_up = if vm.left {
                            KButton::Left
                        } else {
                            KButton::Right
                        };
                        vm.queue.push_front(MouseOp::Up(pending_up));
                    }
                    break;
                }
                if vm.pos.is_some() {
                    window.set_physical_cursor_position(None);
                    let ev = CursorLeft {
                        window: window_entity,
                    };
                    left_window.write(ev.clone());
                    stream.write(WindowEvent::CursorLeft(ev));
                    vm.pos = None;
                }
            }
        }
        vm.queue.pop_front();
    }
}

#[cfg(test)]
mod tests {
    use bevy::window::CursorLeft;

    use super::*;
    use crate::ui_script::{collect_input_records, InputRecord, InputRecords, Record};

    fn kind(r: &InputRecord) -> String {
        match &r.record {
            Record::Move => "move".into(),
            Record::Button { button, state } => format!("{button:?} {state:?}"),
            Record::Wheel { .. } => "wheel".into(),
            Record::Key(k) => format!("{:?}", k.key_code),
        }
    }

    /// A tap reaches benilla's input records, which the stock interface's clicks are dispatched
    /// from: the move, the press and the release, a frame each and at the tap's point; then a wheel
    /// notch. Upstream reads the window's stream alone, so a virtual mouse that only wrote the
    /// typed messages hovered and never clicked (iNilla 0.4.0's dead realm wizard).
    #[test]
    fn a_tap_and_a_notch_reach_the_input_records() {
        let mut world = World::new();
        world.init_resource::<Messages<CursorMoved>>();
        world.init_resource::<Messages<CursorLeft>>();
        world.init_resource::<Messages<MouseButtonInput>>();
        world.init_resource::<Messages<MouseMotion>>();
        world.init_resource::<Messages<MouseWheel>>();
        world.init_resource::<Messages<WindowEvent>>();
        world.init_resource::<ButtonInput<KeyCode>>();
        world.init_resource::<InputRecords>();
        world.spawn((Window::default(), PrimaryWindow));
        world.init_resource::<VirtualMouse>();
        let apply = world.register_system(apply);
        let collect = world.register_system(collect_input_records);

        let at = Some(Vec2::new(40.0, 30.0));
        for (op, want) in [
            (MouseOp::MoveTo([40.0, 30.0]), "move"),
            (MouseOp::Down(KButton::Left), "Left Pressed"),
            (MouseOp::Up(KButton::Left), "Left Released"),
            (MouseOp::Wheel(1.0), "wheel"),
        ] {
            world.resource_mut::<VirtualMouse>().push(op);
            world.run_system(apply).expect("the virtual mouse applies");
            world.run_system(collect).expect("the records collect");
            let got: Vec<(String, Option<Vec2>)> = world
                .resource::<InputRecords>()
                .iter()
                .map(|r| (kind(r), r.at))
                .collect();
            assert_eq!(got, vec![(want.to_string(), at)], "the frame of {want}");
        }
    }
}
