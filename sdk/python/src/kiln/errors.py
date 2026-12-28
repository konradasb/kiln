"""The errors of this package."""

from ._models import ErrorCode, Problem


class KilnError(Exception):
    """The base class of all errors, except :class:`TimeoutError` and invalid arguments."""


class ProblemError(KilnError):
    """An error that Kiln has reported. Its code identifies the cause.

    For example::

        try:
            client.start("web")
        except kiln.ProblemError as error:
            if error.code != kiln.ErrorCode.VM_NOT_FOUND:
                raise
    """

    def __init__(self, problem: Problem) -> None:
        self.problem = problem
        """The details: the failed operation, the cause and the fix."""
        fix = f" ({problem.fix})" if problem.fix else ""
        super().__init__(f"{problem.detail}{fix} [{problem.code}]")

    @property
    def code(self) -> ErrorCode:
        """The stable error code."""
        return ErrorCode(self.problem.code)


class NotConnectedError(KilnError, ConnectionError):
    """No process listens on the socket or the address: the VM does not exist yet or any more.

    A VM on another host can have other causes, such as an invalid certificate.
    """


class AccessDeniedError(KilnError):
    """The server of a remote VM refused the access token or the certificate of the client."""


class NotPossibleRemotelyError(KilnError):
    """The request requires open files, which cannot be sent to another host."""


class ConnectionLostError(KilnError, ConnectionError):
    """The connection ended before the response arrived. The operation may have taken place."""


class InvalidResponseError(KilnError):
    """The response is invalid: the server is not Kiln, or its version is too new."""


class LaunchError(KilnError):
    """A Kiln process did not start."""


class NetworkError(KilnError):
    """The ``kiln`` program did not create the requested networks."""


class PortClosedError(KilnError):
    """The guest is running, but no program listens on the port."""


class AgentError(KilnError):
    """The guest agent refused a request, or its response is invalid."""


class AgentTooOldError(AgentError):
    """The guest agent is from a release without this operation.

    Replace the program ``kiln-agent`` in the image of the guest.
    """


class CopyTooLargeError(AgentError):
    """The guest has sent more than the maximum size of a copy."""


class OutputTooLargeError(AgentError):
    """A command has written more than the maximum size of its output, and was killed."""

    stdout: "str | bytes | None" = None
    """The beginning of the standard output, after :meth:`Agent.run`."""

    stderr: "str | bytes | None" = None
    """The beginning of the standard error, after :meth:`Agent.run`."""


class GuestConnectionResetError(AgentError, ConnectionResetError):
    """The server in the guest has aborted the connection."""


class GuestFileNotFoundError(AgentError, FileNotFoundError):
    """The program, file, directory or user does not exist in the guest."""


class GuestPermissionError(AgentError, PermissionError):
    """The guest denied the permission for the operation."""
