use crate::{Error, Result};
use getargs_derive::GetArgs;
use xila::file_system::Permissions;

use super::{CommandContext, Options, paths::resolve_path};

#[derive(GetArgs)]
#[command(
    name = "chmod",
    about = "Change file or directory permissions. MODE is octal 000-777 (an optional leading zero is accepted). Symbolic modes, special bits and recursion are unsupported."
)]
pub(super) struct ChmodArguments<'a> {
    mode: &'a str,
    path: &'a str,
}

fn parse_mode(mode: &str) -> Result<Permissions> {
    // Check syntax before parsing: from_str_radix also accepts a leading '+'.
    if mode.is_empty() || mode.len() > 4 || !mode.bytes().all(|byte| matches!(byte, b'0'..=b'7')) {
        return Err(Error::InvalidArgument);
    }
    u16::from_str_radix(mode, 8)
        .ok()
        .and_then(Permissions::from_octal)
        .ok_or(Error::InvalidArgument)
}

pub(super) async fn execute<'a>(
    context: &mut CommandContext<'_>,
    options: &mut Options<'a>,
) -> Result<(), crate::Error<'a>> {
    let ChmodArguments { mode, path } = ChmodArguments::parse(options)?;
    let permissions = parse_mode(mode)?;
    let path = resolve_path(context.current_directory(), path)?;
    context
        .executable_context()
        .virtual_file_system
        .set_permissions(context.task_id(), &path, permissions)
        .await
        .map_err(Error::FailedToSetPermissions)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn octal_modes_validate_syntax_and_supported_bits() {
        for (mode, expected) in [
            ("0", 0),
            ("000", 0),
            ("644", 0o644),
            ("0755", 0o755),
            ("777", 0o777),
        ] {
            assert_eq!(parse_mode(mode).unwrap().as_u16(), expected);
        }
        for mode in [
            "", "888", "-1", "+644", "u+x", "0o755", "1000", "4755", "7777", "00000", " 644",
        ] {
            assert!(parse_mode(mode).is_err(), "accepted {mode}");
        }
    }

    #[test]
    fn requires_mode_and_exactly_one_path() {
        for args in [
            alloc::vec![],
            alloc::vec!["644"],
            alloc::vec!["644", "a", "b"],
            alloc::vec!["-R", "644", "a"],
        ] {
            assert!(ChmodArguments::parse(&mut getargs::Options::new(args.into_iter())).is_err());
        }
    }
}

#[cfg(all(
    test,
    any(target_os = "linux", target_os = "macos", target_os = "windows")
))]
mod filesystem_tests {
    use super::*;
    use crate::execution::tests::{run, shell};
    use alloc::borrow::ToOwned;
    use xila::task;
    use xila::{
        file_system::{AccessFlags, CreateFlags, Flags, Path},
        users::{GroupIdentifier, UserIdentifier},
        virtual_file_system::{Directory, File},
    };

    #[task::test]
    async fn changes_file_and_directory_modes_and_enforces_ownership() {
        let mut shell = shell().await;
        let (services, task) = (shell.context, shell.task);
        let vfs = services.virtual_file_system;
        Directory::create(vfs, task, "/chmod_test").await.unwrap();
        Directory::create(vfs, task, "/chmod_test/directory")
            .await
            .unwrap();
        File::open(
            vfs,
            task,
            "/chmod_test/file",
            Flags::new(AccessFlags::Write, Some(CreateFlags::Create), None),
        )
        .await
        .unwrap()
        .close(vfs)
        .await
        .unwrap();
        shell.current_directory = Path::from_str("/chmod_test").to_owned();
        run(&mut shell, "chmod 0640 file").await.unwrap();
        run(&mut shell, "chmod 700 /chmod_test/directory")
            .await
            .unwrap();
        assert_eq!(
            vfs.get_statistics(&"/chmod_test/file")
                .await
                .unwrap()
                .permissions
                .as_u16(),
            0o640
        );
        assert_eq!(
            vfs.get_statistics(&"/chmod_test/directory")
                .await
                .unwrap()
                .permissions
                .as_u16(),
            0o700
        );
        assert!(run(&mut shell, "chmod 888 file").await.is_err());
        assert!(matches!(
            run(&mut shell, "chmod 644 missing").await,
            Err(Error::FailedToSetPermissions(_))
        ));
        let owner = UserIdentifier::new(263);
        let other = UserIdentifier::new(264);
        for (user, name) in [(owner, "chmod_owner"), (other, "chmod_other")] {
            services
                .users_manager
                .add_user(
                    user,
                    name,
                    GroupIdentifier::ROOT,
                    &alloc::format!("/users/{name}"),
                )
                .unwrap();
        }
        vfs.set_ownership(task, &"/chmod_test/file", Some(owner), None)
            .await
            .unwrap();
        vfs.set_ownership(task, &"/chmod_test/directory", Some(owner), None)
            .await
            .unwrap();
        services.task_manager.set_user(task, owner).unwrap();
        run(&mut shell, "chmod 600 file").await.unwrap();
        run(&mut shell, "chmod 750 directory").await.unwrap();
        services.task_manager.set_user(task, other).unwrap();
        assert!(matches!(
            run(&mut shell, "chmod 777 file").await,
            Err(Error::FailedToSetPermissions(
                xila::io_error::Kind::PermissionDenied
            ))
        ));
        assert!(matches!(
            run(&mut shell, "chmod 777 directory").await,
            Err(Error::FailedToSetPermissions(
                xila::io_error::Kind::PermissionDenied
            ))
        ));
        assert_eq!(
            vfs.get_statistics(&"/chmod_test/file")
                .await
                .unwrap()
                .permissions
                .as_u16(),
            0o600
        );
        services
            .task_manager
            .set_user(task, UserIdentifier::ROOT)
            .unwrap();
        run(&mut shell, "chmod 000 file").await.unwrap();
        assert_eq!(
            vfs.get_statistics(&"/chmod_test/file")
                .await
                .unwrap()
                .permissions,
            Permissions::NONE
        );
        assert_eq!(
            resolve_path(&shell.current_directory, "./directory").unwrap(),
            Path::from_str("/chmod_test/directory").to_owned()
        );
    }
}
