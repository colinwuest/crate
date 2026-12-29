#!/bin/sh
# Starts the Docker image, and checks that it serves, keeps its files and stops when asked.
#   tools/try-image.sh <image> [version]
set -eu
image=$1 version=${2:-} name=crate-try-$$
trap 'docker rm -f "$name" > /dev/null 2>&1; docker volume rm "$name" > /dev/null 2>&1' EXIT

start() {
    docker run -d --name "$name" -v "$name:/data" "$image" > /dev/null
    for _ in 1 2 3 4 5 6 7 8 9 10; do
        docker logs "$name" 2>&1 | grep -q "Listening on UDP" && return
        sleep 1
    done
    docker logs "$name"
    exit 1
}
identity() { docker cp "$name:/data/server-cert.der" - | sha256sum; }

start
docker logs "$name" 2>&1 | grep "CRATE server $version"
docker exec "$name" crate-server --check
# To update itself it has to reach GitHub, and to own its program and the folder around it.
docker exec "$name" crate-server --update
owned=$(docker export "$name" | tar -tv --numeric-owner | grep -cE ' 65532/65532 .* crate/(crate-server)?$')
test "$owned" = 2
before=$(identity)
docker stop -t 8 "$name" > /dev/null
test "$(docker inspect -f '{{.State.ExitCode}}' "$name")" = 0
docker logs "$name" 2>&1 | grep "Shutting down"
docker rm "$name" > /dev/null
start
test "$(identity)" = "$before"
echo "The image works."
