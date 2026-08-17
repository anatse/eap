# P2-11 reference Jenkins image -- pre-bakes the plugins and OS tools the
# demo pipeline needs (git for cloning, openssl for real HMAC-SHA256
# signature verification matching scripts/webhook-receiver-example.py's
# own logic, curl for reporting check runs) so container restarts don't
# pay a plugin-install/apt-install cost every time.
#
# `make`/`build-essential`/`pkg-config`/`libssl-dev` (this project's own
# real PR-build gate, `build.sh` -> `make pr`, needs a real toolchain to
# link Rust crates that build native C dependencies against) and
# `nodejs`/`npm` (`make web-build`/`web-lint`, the web/ frontend half of
# that same gate) -- Rust itself is deliberately *not* baked in here
# (`build.sh` bootstraps it via rustup on first run instead, into the
# `demo_jenkins_data` volume, which persists across job runs on this
# same agent) -- keeps this image's own build fast and this project's
# real toolchain version one `rustup` command away from current, not
# pinned to whatever this base image's own Debian release happens to
# package.
#
# Node via NodeSource's own setup script, not the base image's Debian
# package -- found live: `npm ci` on a real build printed a real
# EBADENGINE warning, because Debian's packaged `nodejs` (20.19.2 here)
# is older than `react-router@8`'s own declared `engines.node` floor
# (>=22.22.0). The point of this project's "any warning is an error"
# rule (IMPLEMENTATION_PRINCIPLES.md §4a) is to fix the real cause, not
# add a suppression -- so the agent gets an actually-current Node LTS
# instead.
FROM docker.io/jenkins/jenkins:lts-jdk17

USER root
RUN apt-get update \
    && apt-get install -y --no-install-recommends \
       git curl openssl ca-certificates gnupg \
       make build-essential pkg-config libssl-dev \
    && curl -fsSL https://deb.nodesource.com/setup_22.x | bash - \
    && apt-get install -y --no-install-recommends nodejs \
    && rm -rf /var/lib/apt/lists/*
USER jenkins

ENV JAVA_OPTS="-Djenkins.install.runSetupWizard=false"

COPY plugins.txt /usr/share/jenkins/ref/plugins.txt
# `-Djava.net.preferIPv4Stack=true`: found live, the hard way -- this
# host has no real IPv6 route (only a link-local address, `ip -6 route
# show default` is empty) but DNS still returns AAAA records for the
# Jenkins update center and its plugin mirrors, and the JVM's own
# default dual-stack behavior tries each IPv6 candidate first. On the
# host, that fails instantly ("Сеть недоступна"/network unreachable);
# inside this build container it instead hangs on a slow per-connection
# timeout, compounding across dozens of plugin downloads into a genuine
# 29-minute stall (confirmed: the download process sat at ~12s of real
# CPU time across that whole wall-clock span -- stuck, not merely slow).
# Forcing IPv4 makes every one of those connections resolve immediately.
RUN JAVA_TOOL_OPTIONS="-Djava.net.preferIPv4Stack=true" jenkins-plugin-cli --plugin-file /usr/share/jenkins/ref/plugins.txt

# Dev-mode only -- see the script's own doc for why disabling security is
# an acceptable, documented choice on this throwaway demo stand.
COPY disable-security.groovy /usr/share/jenkins/ref/init.groovy.d/disable-security.groovy
COPY configure-url.groovy /usr/share/jenkins/ref/init.groovy.d/configure-url.groovy
