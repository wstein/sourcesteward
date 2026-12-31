#!/bin/sh
# SPDX-License-Identifier: EUPL-1.2
printf '%s\n' 'stw installer: No recommended public release is available.' \
    'Releases v0.5.0–v0.7.0 are legacy and are not recommended.' \
    'The next planned release is v0.10.0; development builds are for evaluation in disposable repositories only.' >&2
exit 1
