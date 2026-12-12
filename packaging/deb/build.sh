#!/bin/sh
# Builds the Ubuntu package into dist/. Needs only Docker.
set -eu
cd "$(dirname "$0")/../.."
exec docker build -f packaging/deb/Dockerfile --output dist .
