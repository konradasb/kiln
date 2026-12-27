package kiln

import "errors"

// The errors for a missing or invalid response. Match them with [errors.Is].
var (
	// ErrNotConnected means that no process listens at the socket or the address,
	// because the VM does not exist yet or any more. For a remote VM, the error
	// also matches [ErrHostNotReached], and can have other causes, such as an
	// invalid certificate.
	ErrNotConnected = errors.New("kiln: cannot connect to Kiln")

	// ErrInterrupted means that the connection ended before the response arrived.
	// It is unknown whether the operation took place.
	ErrInterrupted = errors.New("kiln: the connection ended early")

	// ErrInvalidResponse means that the response is invalid: the server is not
	// Kiln, or its version is too new.
	ErrInvalidResponse = errors.New("kiln: invalid response")
)

// Error is an error that Kiln has reported. It matches its [ErrorCode] with
// [errors.Is].
type Error struct {
	// Code is the stable error code.
	Code ErrorCode `json:"code"`

	// Title is a short description of the code.
	Title string `json:"title"`

	// Detail describes the failed operation and the cause.
	Detail string `json:"detail"`

	// Fix describes how to fix the error, if this is specific to the request.
	Fix string `json:"fix,omitempty"`

	// Pointer refers to the invalid field of the request, as a JSON Pointer.
	Pointer string `json:"pointer,omitempty"`

	// URL is the address of the documentation of the code.
	URL string `json:"type"`

	// Status is the HTTP status of the response.
	Status int `json:"status"`
}

// Error returns the detail, the fix and the code.
func (e *Error) Error() string {
	message := "kiln: " + e.Detail
	if e.Fix != "" {
		message += " (" + e.Fix + ")"
	}
	return message + " [" + string(e.Code) + "]"
}

// Is returns whether target is the code of this error.
func (e *Error) Is(target error) bool {
	code, isCode := target.(ErrorCode)
	return isCode && code == e.Code
}
