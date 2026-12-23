#[cfg(all(test, target_os = "linux"))]
pub(crate) mod tests {
    use xila::graphics::appearance::Appearance;
    use xila::graphics::appearance::restore_appearance;
    use xila::task;
    use xila::{file_system::Permissions, virtual_file_system::File};

    #[task::test]
    async fn preferences_survive_reopening_and_invalid_files_load_defaults() {
        let standard = testing::initialize(false, false).await;
        let context = standard.context;
        let task = context.task_manager.get_current_task_identifier().await;
        let vfs = context.virtual_file_system;
        let path = vfs
            .get_user_home(xila::users::UserIdentifier::ROOT)
            .await
            .unwrap()
            .append(".appearance")
            .unwrap();
        let root_home = vfs
            .ensure_user_home(task, xila::users::UserIdentifier::ROOT)
            .await
            .unwrap();
        assert_eq!(root_home.as_str(), xila::users::ROOT_HOME);
        let stats = vfs.get_statistics(&root_home).await.unwrap();
        assert_eq!(stats.permissions, Permissions::USER_FULL);
        let graphics = alloc::boxed::Box::leak(alloc::boxed::Box::new(
            xila::graphics::initialize(
                context.time_manager,
                &HeadlessScreen,
                &HeadlessScreen,
                xila::graphics::input::InputKind::Pointer,
                1024,
                false,
            )
            .await,
        ));
        assert_eq!(
            Appearance::load(graphics, vfs, task).await.unwrap(),
            Appearance::default()
        );
        let appearance = Appearance {
            is_dark: false,
            primary: 3,
            secondary: 5,
            ..Appearance::default()
        };
        appearance.save(vfs, task).await.unwrap();
        assert_eq!(
            vfs.get_statistics(&path).await.unwrap().permissions,
            Permissions::USER_READ_WRITE
        );
        assert_eq!(
            Appearance::load(graphics, vfs, task).await.unwrap(),
            appearance
        );
        let replacement = Appearance {
            primary: 2,
            ..appearance
        };
        replacement.save(vfs, task).await.unwrap();
        assert_eq!(
            Appearance::load(graphics, vfs, task).await.unwrap(),
            replacement
        );
        File::write_to_path(vfs, task, &path, b"broken")
            .await
            .unwrap();
        graphics.set_brightness(100).await.unwrap();
        let fallback = Appearance {
            brightness: 100,
            ..Appearance::default()
        };
        assert_eq!(
            Appearance::load(graphics, vfs, task).await.unwrap(),
            fallback
        );
        replacement.save(vfs, task).await.unwrap();
        let mut oversized = alloc::vec::Vec::new();
        File::read_from_path(vfs, task, &path, &mut oversized)
            .await
            .unwrap();
        oversized.push(0);
        File::write_to_path(vfs, task, &path, &oversized)
            .await
            .unwrap();
        assert_eq!(
            Appearance::load(graphics, vfs, task).await.unwrap(),
            fallback
        );

        let user = xila::users::UserIdentifier::new(42);
        let group = xila::users::GroupIdentifier::new(42);
        context
            .users_manager
            .add_group(group, "appearance-test", &[])
            .await
            .unwrap();
        context
            .users_manager
            .add_user(user, "appearance-test", group, "/users/appearance-test")
            .await
            .unwrap();
        let home = vfs.ensure_user_home(task, user).await.unwrap();
        assert_eq!(home.as_str(), "/users/appearance-test");
        let stats = vfs.get_statistics(&home).await.unwrap();
        assert_eq!(stats.user, user);
        assert_eq!(stats.group, group);
        assert_eq!(stats.permissions, Permissions::USER_FULL);
        context.task_manager.set_user(task, user).unwrap();
        context.task_manager.set_group(task, group).unwrap();
        // Every user starts with their own defaults and cannot read root's record.
        assert_eq!(
            Appearance::load(graphics, vfs, task).await.unwrap(),
            Appearance::default()
        );
        assert!(
            File::open(
                vfs,
                task,
                &path,
                xila::file_system::AccessFlags::Read.into()
            )
            .await
            .is_err()
        );
        replacement.save(vfs, task).await.unwrap();
        assert_eq!(
            Appearance::load(graphics, vfs, task).await.unwrap(),
            replacement
        );
        context
            .task_manager
            .set_user(task, xila::users::UserIdentifier::ROOT)
            .unwrap();
        context
            .task_manager
            .set_group(task, xila::users::GroupIdentifier::ROOT)
            .unwrap();

        // Root still has the oversized record.
        assert_eq!(
            Appearance::load(graphics, vfs, task).await.unwrap(),
            fallback
        );
        graphics
            .set_brightness(device::screen::BRIGHTNESS_FULL)
            .await
            .unwrap();
        // Simulate boot, then exercise the real controls and a second window
        // without a native display server.
        replacement.save(vfs, task).await.unwrap();
        xila::graphics::set_ffi_manager(graphics);
        restore_appearance(graphics, vfs, task).await;
        crate::tabs::appearance::tests::exercise_ui(context, graphics).await;
        #[cfg(feature = "network-settings")]
        crate::tabs::network::wifi::tests::exercise_ui(context, graphics).await;
        crate::tabs::time_zone::tests::exercise_ui(context, graphics).await;
        // After the two calls above: it uses their Wi-Fi interface, and the
        // time zone test expects that no setting is stored.
        #[cfg(feature = "first-boot-assistant")]
        crate::first_boot::tests::exercise_ui(context, graphics).await;
        crate::settings::tests::exercise_password_change(context, graphics).await;
        crate::settings::tests::exercise_suspended_password_change(context, graphics).await;
        // Run last because the lifecycle controller accepts one restart per process.
        #[cfg(feature = "factory-reset")]
        crate::tabs::general::tests::exercise_factory_reset(context, graphics).await;
    }

    /// Backlight level of the test screen, which has brightness control.
    pub(crate) static SCREEN_BRIGHTNESS: critical_section::Mutex<core::cell::Cell<u8>> =
        critical_section::Mutex::new(core::cell::Cell::new(device::screen::BRIGHTNESS_FULL));

    pub(crate) fn screen_brightness() -> u8 {
        critical_section::with(|section| SCREEN_BRIGHTNESS.borrow(section).get())
    }

    struct HeadlessScreen;
    impl xila::file_system::MountOperations for HeadlessScreen {}
    impl xila::file_system::DirectCharacterDevice for HeadlessScreen {}
    impl xila::file_system::DirectBaseOperations for HeadlessScreen {
        fn read(
            &self,
            _cx: &mut core::task::Context<'_>,
            _: &mut [u8],
            _: u64,
        ) -> core::task::Poll<xila::io_error::Result<usize>> {
            xila::file_system::ready(|| Ok(0))
        }
        fn write(
            &self,
            _cx: &mut core::task::Context<'_>,
            buffer: &[u8],
            _: u64,
        ) -> core::task::Poll<xila::io_error::Result<usize>> {
            xila::file_system::ready(|| Ok(buffer.len()))
        }
        fn control(
            &self,
            _cx: &mut core::task::Context<'_>,
            command: xila::file_system::ControlCommandIdentifier,
            input: &xila::shared::AnyByLayout,
            output: &mut xila::shared::AnyByLayout,
        ) -> core::task::Poll<xila::io_error::Result<()>> {
            xila::file_system::ready(|| {
                use device::screen::{GET_BRIGHTNESS, GET_RESOLUTION, SET_BRIGHTNESS};
                use xila::file_system::ControlCommand;
                match command {
                    GET_RESOLUTION::IDENTIFIER => {
                        *GET_RESOLUTION::cast_output(output)? =
                            device::screen::Point::new(800, 600);
                        Ok(())
                    }
                    GET_BRIGHTNESS::IDENTIFIER => {
                        *GET_BRIGHTNESS::cast_output(output)? = screen_brightness();
                        Ok(())
                    }
                    SET_BRIGHTNESS::IDENTIFIER => {
                        let level = *SET_BRIGHTNESS::cast_input(input)?;
                        critical_section::with(|section| {
                            SCREEN_BRIGHTNESS.borrow(section).set(level)
                        });
                        Ok(())
                    }
                    _ => Err(xila::io_error::Kind::Unsupported),
                }
            })
        }
    }
}
