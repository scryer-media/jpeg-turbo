# Security policy

## Supported versions

Only the latest published release of `jpeg-turbo` receives fixes.

## Reporting a vulnerability

Please do not open a public issue for security problems. Report privately
through GitHub at <https://github.com/scryer-media/jpeg-turbo/security/advisories/new>
(the Security tab, "Report a vulnerability"). A fix ships as a new release of
the crate, credited to you unless you ask otherwise.

## What counts

An image decoder's attack surface is its input, and every field in a JPEG file
is attacker-controlled. Reports of panics, out-of-bounds reads, unbounded
allocation or hangs on crafted images are security reports and are handled as
such. So is a file that gets past a limit of `DecodeLimits`, or a decode that
allocates more than `Still::memory_estimate` gave for it.
[docs/decoding.md](docs/decoding.md) says what the limits bound. Include the
image if you can.

This crate is a hard fork of `zune-jpeg`, from
[zune-image](https://github.com/etemesi254/zune-image), and is not kept in step
with it. A bug that exists there too is still fixed and released here; we do
not hold a fix for it, and we do not disclose on its behalf.
