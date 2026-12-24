//! The icon and its menu.

#[cfg(any(target_os = "macos", windows))]
pub use real::show;

#[cfg(any(target_os = "macos", windows))]
mod real {
    use std::{
        sync::{Arc, mpsc},
        thread,
    };

    use anyhow::Context;
    use tao::{
        event::{Event, StartCause},
        event_loop::{ControlFlow, EventLoopBuilder},
    };
    use tray_icon::{
        Icon, TrayIcon, TrayIconBuilder,
        menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
    };

    use crate::keeper::{Keeper, News, Request, View};

    /// Black, for the system to colour, on macOS.
    const TEMPLATE: bool = cfg!(target_os = "macos");

    enum Happened {
        News(News),
        Menu(MenuEvent),
    }

    struct Tray {
        icon: TrayIcon,
        state: MenuItem,
        normal: Icon,
        attention: Icon,
    }

    const REQUESTS: [(&str, &str, Request); 4] = [
        ("open", "開啟主控台", Request::OpenConsole),
        ("restart", "重新啟動", Request::Restart),
        ("logs", "開啟 log 資料夾", Request::OpenLogs),
        ("quit", "結束 homepigeon", Request::Quit),
    ];

    impl Tray {
        fn new() -> anyhow::Result<Self> {
            let menu = Menu::new();
            let state = MenuItem::new("homepigeon", false, None);
            menu.append(&state)?;
            menu.append(&PredefinedMenuItem::separator())?;
            for (id, text, request) in REQUESTS {
                if request == Request::Quit {
                    menu.append(&PredefinedMenuItem::separator())?;
                }
                menu.append(&MenuItem::with_id(id, text, true, None))?;
            }
            let (normal, attention) = pictures()?;
            let builder = TrayIconBuilder::new()
                .with_id("homepigeon")
                .with_menu(Box::new(menu))
                .with_tooltip("homepigeon");
            let icon = if TEMPLATE {
                builder.with_icon_templated(normal.clone())
            } else {
                builder.with_icon(normal.clone())
            }
            .build()?;
            Ok(Self {
                icon,
                state,
                normal,
                attention,
            })
        }

        /// A failure leaves the last one, which the next change corrects.
        fn update(&self, view: &View) {
            let picture = if view.attention {
                &self.attention
            } else {
                &self.normal
            };
            self.state.set_text(&view.text);
            let picture = Some(picture.clone());
            let _ = if TEMPLATE {
                self.icon.set_icon_templated(picture)
            } else {
                self.icon.set_icon(picture)
            };
            let _ = self
                .icon
                .set_tooltip(Some(format!("homepigeon：{}", view.text)));
        }
    }

    fn pictures() -> anyhow::Result<(Icon, Icon)> {
        #[cfg(target_os = "macos")]
        let (normal, attention) = (
            &include_bytes!("../../../packaging/icons/tray-macos.png")[..],
            &include_bytes!("../../../packaging/icons/tray-macos-attention.png")[..],
        );
        #[cfg(windows)]
        let (normal, attention) = (
            &include_bytes!("../../../packaging/icons/tray-windows.png")[..],
            &include_bytes!("../../../packaging/icons/tray-windows-attention.png")[..],
        );
        Ok((picture(normal)?, picture(attention)?))
    }

    fn picture(file: &[u8]) -> anyhow::Result<Icon> {
        let mut reader = png::Decoder::new(std::io::Cursor::new(file)).read_info()?;
        let size = reader.output_buffer_size().context("an icon is too big")?;
        let mut pixels = vec![0; size];
        let info = reader.next_frame(&mut pixels)?;
        anyhow::ensure!(info.color_type == png::ColorType::Rgba, "not RGBA");
        Ok(Icon::from_rgba(pixels, info.width, info.height)?)
    }

    pub fn show(keeper: Keeper) -> anyhow::Result<()> {
        #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
        let mut events = EventLoopBuilder::<Happened>::with_user_event().build();
        #[cfg(target_os = "macos")]
        {
            // Neither in the Dock nor with a menu of its own.
            use tao::platform::macos::{ActivationPolicy, EventLoopExtMacOS};
            events.set_activation_policy(ActivationPolicy::Accessory);
        }
        let proxy = events.create_proxy();
        MenuEvent::set_event_handler(Some(Arc::new(move |event| {
            let _ = proxy.send_event(Happened::Menu(event));
        })));
        let (requests, receiver) = mpsc::channel();
        let proxy = events.create_proxy();
        thread::spawn(move || {
            keeper.run(&receiver, |news| {
                let _ = proxy.send_event(Happened::News(news));
            });
        });

        let mut tray: Option<Tray> = None;
        // Leaves with the process.
        events.run(move |event, _, flow| {
            *flow = ControlFlow::Wait;
            match event {
                // Not earlier, or macOS misplaces it.
                Event::NewEvents(StartCause::Init) => match Tray::new() {
                    Ok(new) => tray = Some(new),
                    // Nobody could end what they cannot see.
                    Err(error) => {
                        eprintln!("homepigeon-app: {error:#}");
                        let _ = requests.send(Request::Quit);
                    }
                },
                // Opened again while it runs.
                Event::Reopen { .. } => {
                    let _ = requests.send(Request::OpenConsole);
                }
                Event::UserEvent(Happened::Menu(event)) => {
                    let request = REQUESTS.iter().find(|(id, ..)| event.id() == id);
                    if let Some((.., request)) = request {
                        let _ = requests.send(*request);
                    }
                }
                Event::UserEvent(Happened::News(News::View(view))) => {
                    if let Some(tray) = &tray {
                        tray.update(&view);
                    }
                }
                Event::UserEvent(Happened::News(News::Ended)) => {
                    tray = None;
                    *flow = ControlFlow::Exit;
                }
                _ => {}
            }
        })
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn the_pictures_can_be_read() {
            super::pictures().unwrap();
        }
    }
}
