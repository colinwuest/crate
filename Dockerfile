# The server, from the package on the releases page:
#   docker build -t crate-server -f Dockerfile <folder with crate-server-linux.tar.gz>
FROM busybox:1.37 AS files
ADD crate-server-linux.tar.gz /files/crate/
RUN mkdir /files/data

FROM gcr.io/distroless/cc-debian13:nonroot
LABEL org.opencontainers.image.title="CRATE server" \
      org.opencontainers.image.source="https://github.com/colinwuest/crate" \
      org.opencontainers.image.licenses="GPL-3.0-only"
# The server owns its program, so that it can update itself.
COPY --from=files --chown=65532:65532 /files/ /
ENV PATH=/crate
WORKDIR /data
VOLUME /data
EXPOSE 9990/udp
ENTRYPOINT ["crate-server"]
