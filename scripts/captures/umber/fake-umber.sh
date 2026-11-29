#!/bin/sh
# Stands in for Umber's program: says what it was asked and where it was told to export, then ends. (The real one is a window that stays up.)
echo "args: $*" >> "${FAKE_UMBER_LOG:-/tmp/fake-umber.log}"
echo "export dir: $UMBER_EXPORT_DIR" >> "${FAKE_UMBER_LOG:-/tmp/fake-umber.log}"
