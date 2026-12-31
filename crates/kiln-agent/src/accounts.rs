//! Lookup of guest users in `/etc/passwd` and `/etc/group`.
//!
//! The C library also supports other sources, such as LDAP, through dynamically loaded modules. A
//! static program cannot load these modules.

use std::{fs, io};

use kiln_agent_protocol::Reason;

use crate::service::ServiceError;

/// The user database.
const USERS: &str = "/etc/passwd";

/// The group database.
const GROUPS: &str = "/etc/group";

/// The user that runs a command.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Account {
    /// The user name.
    pub(crate) name: String,
    /// The user ID.
    pub(crate) user: u32,
    /// The primary group ID.
    pub(crate) group: u32,
    /// The IDs of all groups of the user, including the primary group.
    pub(crate) groups: Vec<u32>,
    /// The home directory.
    pub(crate) home: String,
}

impl Account {
    /// Looks up the user that a client has selected for a command, in the format of
    /// [`Account::of_image`]. The default is root.
    pub(crate) fn of_command(text: Option<&str>) -> Result<Self, ServiceError> {
        Self::find_of_command(text, &Databases::read()?)
    }

    /// Implements [`Account::of_command`] for these databases.
    fn find_of_command(text: Option<&str>, databases: &Databases) -> Result<Self, ServiceError> {
        // An empty user is a mistake of the client, and the command must not run as root then.
        if text.is_some_and(|text| text.is_empty() || text.starts_with(':')) {
            return Err(absent("user", ""));
        }
        Self::find_of_image(text.unwrap_or_default(), databases)
    }

    /// Looks up a user in the format of an image: `USER` or `USER:GROUP`, each as a name or a
    /// number. An empty user is root. A number needs no entry in the databases.
    pub(crate) fn of_image(text: &str) -> Result<Self, ServiceError> {
        Self::find_of_image(text, &Databases::read()?)
    }

    /// Implements [`Account::of_image`] for these databases.
    fn find_of_image(text: &str, databases: &Databases) -> Result<Self, ServiceError> {
        let (user, group) = text.split_once(':').unwrap_or((text, ""));
        let user = if user.is_empty() { "root" } else { user };
        let mut account = match (Self::find(user, databases), id_of(user)) {
            (Err(_), Some(number)) => {
                databases
                    .user(|entry| entry.user == number)
                    .unwrap_or(Self {
                        user: number,
                        name: number.to_string(),
                        ..Self::root()
                    })
            }
            (result, _) => result?,
        };
        if !group.is_empty() {
            let number = databases.group(group).or_else(|| id_of(group));
            account.group = number.ok_or_else(|| absent("group", group))?;
            // As in Docker, an explicit group replaces the memberships of the user.
            account.groups = vec![account.group];
        }
        Ok(account)
    }

    /// Looks up a user by name in these databases.
    fn find(name: &str, databases: &Databases) -> Result<Self, ServiceError> {
        let found = databases.user(|entry| entry.name == name);
        found
            .or_else(|| (name == "root").then(Self::root))
            .ok_or_else(|| absent("user", name))
    }

    /// Returns the user root, for images without a user database.
    fn root() -> Self {
        Self {
            name: "root".to_owned(),
            user: 0,
            group: 0,
            groups: vec![0],
            home: "/".to_owned(),
        }
    }
}

/// Parses a user or group ID. The kernel has no ID 4294967295: in the system calls that change the
/// user, it means that the process keeps its user, which is root.
pub(crate) fn id_of(text: &str) -> Option<u32> {
    text.parse().ok().filter(|id| *id != u32::MAX)
}

/// Returns the error for a user or a group that does not exist.
fn absent(what: &str, name: &str) -> ServiceError {
    let message = format!("the {what} `{name}` does not exist in the guest");
    ServiceError::new(Reason::NotFound, message)
}

/// Reads a database. Other programs accept any bytes in the comments of the users, so bytes that
/// are not UTF-8 are replaced.
fn read(path: &str) -> Result<String, ServiceError> {
    match fs::read(path) {
        Ok(content) => Ok(String::from_utf8_lossy(&content).into_owned()),
        // The files are optional in an image. The user root exists in any case.
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(ServiceError::refused("read the user database", &error)),
    }
}

/// The contents of both databases.
#[derive(Debug, Default)]
struct Databases {
    /// The content of [`USERS`].
    users: String,
    /// The content of [`GROUPS`].
    groups: String,
}

impl Databases {
    /// Reads the databases.
    fn read() -> Result<Self, ServiceError> {
        Ok(Self {
            users: read(USERS)?,
            groups: read(GROUPS)?,
        })
    }

    /// Returns the first user that meets a condition. Invalid lines are ignored.
    fn user(&self, is_wanted: impl Fn(&Account) -> bool) -> Option<Account> {
        let mut users = self.users.lines().filter_map(user_of_line);
        let mut account = users.find(is_wanted)?;
        for line in self.groups.lines() {
            let mut fields = line.split(':').skip(2);
            let (Some(id), Some(members)) = (fields.next(), fields.next()) else {
                continue;
            };
            let is_member = members.split(',').any(|member| member == account.name);
            if let (true, Some(id)) = (is_member, id_of(id))
                && !account.groups.contains(&id)
            {
                account.groups.push(id);
            }
        }
        Some(account)
    }

    /// Returns the ID of the group with this name.
    fn group(&self, name: &str) -> Option<u32> {
        let mut lines = self.groups.lines().map(|line| line.split(':'));
        let mut fields =
            lines.find_map(|mut fields| (fields.next() == Some(name)).then_some(fields))?;
        id_of(fields.nth(1)?)
    }
}

/// Returns the user of a line with the fields name, password, user ID, group ID, comment, home
/// directory and shell. Only the primary group is known.
fn user_of_line(line: &str) -> Option<Account> {
    let mut fields = line.split(':');
    let name = fields.next().filter(|name| !name.is_empty())?;
    let user = id_of(fields.nth(1)?)?;
    let group = id_of(fields.next()?)?;
    let home = fields.nth(1).filter(|home| !home.is_empty());
    Some(Account {
        name: name.to_owned(),
        user,
        group,
        groups: vec![group],
        home: home.unwrap_or("/").to_owned(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SOME_USERS: &str = "root:x:0:0:root:/root:/bin/sh\n\
        web:x:1000:100:Web,,,:/home/web:/bin/sh\nnobody:x:65534:65534:::\nbroken:x:one\n\
        keep:x:4294967295:0::/:/bin/sh\n";
    const SOME_GROUPS: &str =
        "root:x:0:root\nusers:x:100:\nwheel:x:10:root,web\nall:x:4294967295:web\nold:x:11:webb\n";

    fn databases() -> Databases {
        Databases {
            users: SOME_USERS.to_owned(),
            groups: SOME_GROUPS.to_owned(),
        }
    }

    #[test]
    fn a_user_is_found_with_all_groups() {
        let web = Account::find("web", &databases()).unwrap();
        assert_eq!((web.user, web.group), (1000, 100));
        assert_eq!(web.groups, [100, 10]);
        assert_eq!(web.home, "/home/web");
        let nobody = Account::find("nobody", &databases()).unwrap();
        assert_eq!(nobody.home, "/");
    }

    #[test]
    fn invalid_lines_are_ignored() {
        for name in ["", "we", "broken", "keep", "x"] {
            Account::find(name, &databases()).unwrap_err();
        }
    }

    #[test]
    fn a_database_can_contain_other_encodings() {
        let path = std::env::temp_dir().join(format!("kiln-agent-users-{}", std::process::id()));
        // The comment is in Latin-1.
        fs::write(&path, b"jose:x:1000:100:Jos\xe9:/home/jose:/bin/sh\n").unwrap();
        let users = read(path.to_str().unwrap()).unwrap();
        fs::remove_file(&path).unwrap();
        let groups = read("/nowhere").unwrap();
        let account = Account::find("jose", &Databases { users, groups }).unwrap();
        assert_eq!((account.user, account.group), (1000, 100));
        assert_eq!(account.home, "/home/jose");
    }

    #[test]
    fn an_image_can_use_names_and_numbers() {
        let ids = |text| {
            let account = Account::find_of_image(text, &databases()).unwrap();
            (account.user, account.groups, account.home)
        };
        let home = |path: &str| path.to_owned();
        assert_eq!(ids(""), (0, vec![0, 10], home("/root")));
        assert_eq!(ids("web"), (1000, vec![100, 10], home("/home/web")));
        assert_eq!(ids("1000"), (1000, vec![100, 10], home("/home/web")));
        assert_eq!(ids("web:wheel"), (1000, vec![10], home("/home/web")));
        assert_eq!(ids("web:77"), (1000, vec![77], home("/home/web")));
        assert_eq!(ids("5000"), (5000, vec![0], home("/")));
        assert_eq!(ids("5000:users"), (5000, vec![100], home("/")));
        let none = ["4294967295", "web:4294967295", "4294967295:1000"];
        for text in ["other", "web:other", "-1", "4294967296"]
            .into_iter()
            .chain(none)
        {
            Account::find_of_image(text, &databases()).unwrap_err();
        }
        // A command has the same format, but an empty user is an error.
        for text in ["web", "1000", "5000:users"] {
            let of_command = Account::find_of_command(Some(text), &databases());
            let of_image = Account::find_of_image(text, &databases());
            assert_eq!(of_command.unwrap(), of_image.unwrap());
        }
        let default = Account::find_of_command(None, &databases()).unwrap();
        assert_eq!(default.name, "root");
        for text in ["", ":users", "other"] {
            Account::find_of_command(Some(text), &databases()).unwrap_err();
        }
        // An image without users has only root.
        let empty = Account::find_of_image("root", &Databases::default()).unwrap();
        assert_eq!(empty, Account::root());
    }
}
