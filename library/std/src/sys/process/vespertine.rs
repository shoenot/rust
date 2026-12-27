use super::env::{CommandEnv, CommandEnvs, CommandResolvedEnvs};
pub use crate::ffi::OsString as EnvKey;
use crate::ffi::{OsStr, OsString};
use crate::num::NonZero;
use crate::path::Path;
use crate::process::StdioPipes;
use crate::sys::fs::{File, canonicalize};
use crate::sys::{AsInner, base, native_error, os_error, paths, pipe, unsupported};
use crate::{fmt, io};
use vespertine_abi::tag::CAP_SPAWNER_CONNECT;
use vespertine_abi::{
    AccessRights as R, HandleID, LinkPolicy, ProcInfo, ProcState, ProcTermReason, ProcessInitPackage,
};
use vespertine_base::fs::OpenRequest;
use vespertine_base::launcher::{Channel, Execution, Failure, Place, Program, Spawner};
use vespertine_base::process::Process as NativeProcess;
use vespertine_base::vreg;
use vpacket::packet::ServiceClient;

pub struct Command {
    program: OsString,
    args: Vec<OsString>,
    env: CommandEnv,

    cwd: Option<OsString>,
    stdin: Option<Stdio>,
    stdout: Option<Stdio>,
    stderr: Option<Stdio>,
}

#[derive(Debug)]
pub enum Stdio {
    Inherit,
    Null,
    MakePipe,
    ParentStdout,
    ParentStderr,
    Pipe(ChildPipe),
    InheritFile(File),
}

impl Command {
    pub fn new(program: &OsStr) -> Command {
        Command {
            program: program.to_owned(),
            args: vec![program.to_owned()],
            env: Default::default(),
            cwd: None,
            stdin: None,
            stdout: None,
            stderr: None,
        }
    }

    pub fn arg(&mut self, arg: &OsStr) {
        self.args.push(arg.to_owned());
    }

    pub fn env_mut(&mut self) -> &mut CommandEnv {
        &mut self.env
    }

    pub fn cwd(&mut self, dir: &OsStr) {
        self.cwd = Some(dir.to_owned());
    }

    pub fn stdin(&mut self, stdin: Stdio) {
        self.stdin = Some(stdin);
    }

    pub fn stdout(&mut self, stdout: Stdio) {
        self.stdout = Some(stdout);
    }

    pub fn stderr(&mut self, stderr: Stdio) {
        self.stderr = Some(stderr);
    }

    pub fn get_program(&self) -> &OsStr {
        &self.program
    }

    pub fn get_args(&self) -> CommandArgs<'_> {
        let mut iter = self.args.iter();
        iter.next();
        CommandArgs { iter }
    }

    pub fn get_envs(&self) -> CommandEnvs<'_> {
        self.env.iter()
    }

    pub fn get_env_clear(&self) -> bool {
        self.env.does_clear()
    }

    pub fn get_resolved_envs(&self) -> CommandResolvedEnvs {
        CommandResolvedEnvs::new(self.env.capture())
    }

    pub fn get_current_dir(&self) -> Option<&Path> {
        self.cwd.as_ref().map(|cs| Path::new(cs))
    }

    pub fn spawn(
        &mut self,
        default: Stdio,
        needs_stdin: bool,
    ) -> io::Result<(Process, StdioPipes)> {
        if !self.env.is_unchanged() {
            return unsupported();
        }
        let pkg = package()?;
        let grants = pkg.capabilities();
        let portal = grants
            .iter()
            .find(|g| g.capability == CAP_SPAWNER_CONNECT)
            .ok_or(io::ErrorKind::PermissionDenied)?;
        let name = text(&self.program)?;
        if name.is_empty() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let arguments = self
            .get_args()
            .map(|arg| text(arg).map(String::from))
            .collect::<io::Result<_>>()?;
        let (image, path);
        let program = if name.contains('/') {
            image = base()
                .open(name, OpenRequest::any(R::READ | R::EXECUTE).links(LinkPolicy::Follow))
                .map_err(os_error)?;
            // the child can start in another directory, so a relative path won't do
            path = canonicalize(Path::new(name)).ok();
            Program::File {
                name: name.rsplit('/').next().unwrap(),
                file: image.id(),
                path: path.as_deref().and_then(Path::to_str),
            }
        } else {
            let socket = vreg::VREG_SERVICE.connect(base()).map_err(native_error)?;
            let app = vreg::resolve(&mut ServiceClient::from_transport(socket), name)
                .map_err(launch_error)?;
            Program::Application(app.into_target())
        };

        let dir;
        let cwd = if let Some(path) = self.get_current_dir() {
            let (handle, rights, below) = paths::open_cwd(path)?;
            dir = handle;
            Place {
                handle: dir.id(),
                rights,
                below,
            }
        } else {
            let (rights, below) = paths::current_dir_rights();
            Place {
                handle: pkg.cwd_handle,
                rights,
                below,
            }
        };
        let mut child_pipes = Vec::new();
        let input = if needs_stdin { &default } else { &Stdio::Null };
        let report = if pkg.report_handle == HandleID::NONE {
            pkg.sink_handle
        } else {
            pkg.report_handle
        };
        let mut channel =
            |stdio: &Stdio, inherited, input| -> io::Result<(Channel, Option<ChildPipe>)> {
                let channel = match stdio {
                    Stdio::Inherit => Channel::Inherit(inherited),
                    Stdio::ParentStdout => Channel::Inherit(pkg.sink_handle),
                    Stdio::ParentStderr => Channel::Inherit(report),
                    Stdio::Null => Channel::Null,
                    Stdio::InheritFile(file) => Channel::Object(file.as_inner().id()),
                    Stdio::Pipe(pipe) => Channel::Object(pipe.handle()),
                    Stdio::MakePipe => {
                        let (reader, writer) = pipe::pipe()?;
                        let (child, parent) = if input {
                            (reader, writer)
                        } else {
                            (writer, reader)
                        };
                        let id = child.handle();
                        child_pipes.push(child);
                        return Ok((Channel::Object(id), Some(parent)));
                    }
                };
                Ok((channel, None))
            };
        let (source, stdin) = channel(
            self.stdin.as_ref().unwrap_or(input),
            pkg.source_handle,
            true,
        )?;
        let (sink, stdout) = channel(
            self.stdout.as_ref().unwrap_or(&default),
            pkg.sink_handle,
            false,
        )?;
        let (report, stderr) = channel(self.stderr.as_ref().unwrap_or(&default), report, false)?;
        let exec = Execution {
            program,
            arguments,
            invocation_name: Some(name.into()),
            source,
            sink,
            report,
            root: Place {
                handle: pkg.root_handle,
                rights: pkg.root_rights,
                below: pkg.root_descendant_rights,
            },
            cwd,
            designated: Vec::new(),
            offers: Vec::new(),
            group: Some(pkg.task_group_handle),
        };
        let mut spawner = Spawner::connect(portal.id).map_err(native_error)?;
        let child = spawner
            .spawn_suspended(exec, grants)
            .map_err(launch_error)?;
        drop(child_pipes);
        let pid = child
            .info()
            .map_err(native_error)?
            .pid
            .try_into()
            .map_err(|_| io::ErrorKind::InvalidData)?;
        let handle = child.resume_as_child().map_err(native_error)?;
        Ok((
            Process { handle, pid },
            StdioPipes {
                stdin,
                stdout,
                stderr,
            },
        ))
    }
}

fn package() -> io::Result<&'static ProcessInitPackage> {
    // SAFETY: vrt installs this before main for the lifetime of the process.
    unsafe { vrt::get_init_pkg().as_ref() }.ok_or(io::ErrorKind::Unsupported.into())
}

fn text(value: &OsStr) -> io::Result<&str> {
    value
        .to_str()
        .filter(|s| !s.contains('\0'))
        .ok_or(io::ErrorKind::InvalidInput.into())
}

fn launch_error(error: Failure) -> io::Error {
    use io::ErrorKind as K;
    match error {
        Failure::Native(vespertine_base::Error::Disconnected) => K::BrokenPipe.into(),
        Failure::Native(vespertine_base::Error::Packet(error)) => {
            io::Error::new(K::InvalidInput, error.message)
        }
        Failure::Native(error) => native_error(error),
        Failure::Denied(message) => io::Error::new(K::PermissionDenied, message),
        Failure::NotExecutable(message) => io::Error::new(K::InvalidData, message),
        Failure::NotFound(message) => io::Error::new(K::NotFound, message),
        Failure::InvalidRequest(message) => io::Error::new(K::InvalidInput, message),
        Failure::Other(message) => io::Error::other(message),
    }
}

pub fn output(cmd: &mut Command) -> io::Result<(ExitStatus, Vec<u8>, Vec<u8>)> {
    let (mut process, pipes) = cmd.spawn(Stdio::MakePipe, false)?;
    drop(pipes.stdin);
    let (mut stdout, mut stderr) = (Vec::new(), Vec::new());
    match (pipes.stdout, pipes.stderr) {
        (Some(out), Some(err)) => read_output(out, &mut stdout, err, &mut stderr)?,
        (Some(out), None) => {
            out.read_to_end(&mut stdout)?;
        }
        (None, Some(err)) => {
            err.read_to_end(&mut stderr)?;
        }
        (None, None) => {}
    }
    Ok((process.wait()?, stdout, stderr))
}

impl From<ChildPipe> for Stdio {
    fn from(pipe: ChildPipe) -> Stdio {
        Stdio::Pipe(pipe)
    }
}

impl From<io::Stdout> for Stdio {
    fn from(_: io::Stdout) -> Stdio {
        Stdio::ParentStdout
    }
}

impl From<io::Stderr> for Stdio {
    fn from(_: io::Stderr) -> Stdio {
        Stdio::ParentStderr
    }
}

impl From<File> for Stdio {
    fn from(file: File) -> Stdio {
        Stdio::InheritFile(file)
    }
}

impl fmt::Debug for Command {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if f.alternate() {
            let mut debug_command = f.debug_struct("Command");
            debug_command
                .field("program", &self.program)
                .field("args", &self.args);
            if !self.env.is_unchanged() {
                debug_command.field("env", &self.env);
            }

            if self.cwd.is_some() {
                debug_command.field("cwd", &self.cwd);
            }

            if self.stdin.is_some() {
                debug_command.field("stdin", &self.stdin);
            }
            if self.stdout.is_some() {
                debug_command.field("stdout", &self.stdout);
            }
            if self.stderr.is_some() {
                debug_command.field("stderr", &self.stderr);
            }

            debug_command.finish()
        } else {
            if let Some(ref cwd) = self.cwd {
                write!(f, "cd {cwd:?} && ")?;
            }
            if self.env.does_clear() {
                write!(f, "env -i ")?;
            } else {
                // Removed env vars need the command to be wrapped in `env`.
                let mut any_removed = false;
                for (key, value_opt) in self.get_envs() {
                    if value_opt.is_none() {
                        if !any_removed {
                            write!(f, "env ")?;
                            any_removed = true;
                        }
                        write!(f, "-u {} ", key.to_string_lossy())?;
                    }
                }
            }
            for (key, value_opt) in self.get_envs() {
                if let Some(value) = value_opt {
                    write!(f, "{}={value:?} ", key.to_string_lossy())?;
                }
            }
            if self.program != self.args[0] {
                write!(f, "[{:?}] ", self.program)?;
            }
            write!(f, "{:?}", self.args[0])?;

            for arg in &self.args[1..] {
                write!(f, " {:?}", arg)?;
            }
            Ok(())
        }
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub struct ExitStatus(ProcTermReason, u32);

impl Default for ExitStatus {
    fn default() -> Self {
        Self(ProcTermReason::Exited, 0)
    }
}

impl ExitStatus {
    pub fn exit_ok(&self) -> Result<(), ExitStatusError> {
        if self.code() == Some(0) {
            Ok(())
        } else {
            Err(ExitStatusError(*self))
        }
    }

    pub fn code(&self) -> Option<i32> {
        (self.0 == ProcTermReason::Exited).then_some(self.1 as i32)
    }

    pub fn exit_code(self) -> Option<ExitCode> {
        self.code().map(ExitCode)
    }
}

impl fmt::Display for ExitStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.code() {
            Some(code) => write!(f, "exit code: {code}"),
            None => write!(f, "{:?} ({})", self.0, self.1),
        }
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub struct ExitStatusError(ExitStatus);

impl From<ExitStatusError> for ExitStatus {
    fn from(error: ExitStatusError) -> Self {
        error.0
    }
}

impl ExitStatusError {
    pub fn code(self) -> Option<NonZero<i32>> {
        self.0.code().and_then(NonZero::new)
    }
}

#[derive(PartialEq, Eq, Clone, Copy, Debug)]
pub struct ExitCode(i32);

impl ExitCode {
    pub const SUCCESS: ExitCode = ExitCode(0);
    pub const FAILURE: ExitCode = ExitCode(1);
    pub fn as_i32(&self) -> i32 {
        self.0
    }
}

impl From<u8> for ExitCode {
    fn from(code: u8) -> Self {
        Self(code.into())
    }
}

pub struct Process {
    handle: NativeProcess,
    pid: u32,
}

impl From<ProcInfo> for ExitStatus {
    fn from(info: ProcInfo) -> Self {
        Self(info.term_reason, info.term_code)
    }
}

impl Process {
    pub fn id(&self) -> u32 {
        self.pid
    }

    pub fn kill(&mut self) -> io::Result<()> {
        self.handle.terminate().map_err(native_error)
    }

    pub fn wait(&mut self) -> io::Result<ExitStatus> {
        loop {
            match self.handle.wait().map_err(native_error) {
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                result => return result.map(ExitStatus::from),
            }
        }
    }

    pub fn try_wait(&mut self) -> io::Result<Option<ExitStatus>> {
        let info = self.handle.info().map_err(native_error)?;
        Ok((info.state == ProcState::Terminated).then(|| info.into()))
    }
}

pub struct CommandArgs<'a> {
    iter: crate::slice::Iter<'a, OsString>,
}

impl<'a> Iterator for CommandArgs<'a> {
    type Item = &'a OsStr;
    fn next(&mut self) -> Option<&'a OsStr> {
        self.iter.next().map(|os| &**os)
    }
    fn size_hint(&self) -> (usize, Option<usize>) {
        self.iter.size_hint()
    }
}

impl<'a> ExactSizeIterator for CommandArgs<'a> {
    fn len(&self) -> usize {
        self.iter.len()
    }
    fn is_empty(&self) -> bool {
        self.iter.is_empty()
    }
}

impl<'a> fmt::Debug for CommandArgs<'a> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter.clone()).finish()
    }
}

pub type ChildPipe = crate::sys::pipe::Pipe;

pub fn read_output(
    out: ChildPipe,
    stdout: &mut Vec<u8>,
    err: ChildPipe,
    stderr: &mut Vec<u8>,
) -> io::Result<()> {
    crate::thread::scope(|scope| {
        let reader =
            crate::thread::Builder::new().spawn_scoped(scope, move || err.read_to_end(stderr))?;
        let result = out.read_to_end(stdout);
        drop(out);
        reader.join().unwrap()?;
        result.map(|_| ())
    })
}

pub fn getpid() -> u32 {
    NativeProcess::info_from_handle(package().unwrap().self_handle)
        .unwrap()
        .pid
        .try_into()
        .unwrap()
}
