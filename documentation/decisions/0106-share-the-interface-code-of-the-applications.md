# 0106. Share the interface code of three applications

- Status: Accepted. It supersedes [0016](0016-shared-wasm-response-readers.md) for the validation of the server address.
- Date: 2026-12-28
- Source: Recorded ([workspace issue 21](https://github.com/xila-project/workspace/issues/21))
- Crates: xila-guest-interface, xila-dashboard, xila-home-assistant, xila-shortcuts
- Review trigger: a fourth application needs the same functions, or an application needs a switch in one of them

## Context

Dashboard, Home Assistant and Shortcuts each had a copy of the same small functions: the widgets, the files in the configuration directory, the access token and the check of the server address. The copies were equal or almost equal. A correction of one copy did not reach the others.

## Decision

- The crate `xila-guest-interface` in `libraries/guest_interface` holds these functions. It has the modules `widgets`, `storage` and `endpoint`.
- The library is compiled into each guest. The firmware does not contain it, and it is not a part of the guest library `xila-wasm`.
- A limit is a parameter of the function. A function gets no switch to serve one application only: such a function stays in its application.
- Each application keeps its file names, its limits, its error type and its messages. It converts the error of the library into its own.
- The request, the check of the HTTP status and the texts of the errors stay in each application, as decision 0016 says.

## Impact on the design priorities

- RAM: the reader of a file reserves the length of the file one time. There is no other change.
- Flash memory: zero in the firmware. Two packages get smaller: Dashboard from 195,199 to 184,061 bytes, and Home Assistant from 164,045 to 161,368 bytes. Shortcuts goes from 88,398 to 88,404 bytes. In Dashboard, about 9,000 bytes of the decrease come from `File::read_to_end` with `String::from_utf8` in place of `read_to_string`.
- CPU time: no change.
- Security and stability: the rules for the access token and for the server address are in one place, with tests.
- Maintainability: one copy of each function in place of two or three.

## Alternatives that were rejected

- A copy in each application. Each correction must then be made up to three times.
- The functions in `xila-wasm`. That crate also contains the runtime, and its interface is the interface for all guests.
- One shared function for the request. The headers, the limits and the errors differ, so it needs more than one switch.

## Consequences

- A new application with a screen uses this library for the functions that it has.
- Weather, Clock and other applications still have some equal small widget functions. They can move to the library in a later change.

## References

- [Decision 0016](0016-shared-wasm-response-readers.md)
- `libraries/guest_interface/`
