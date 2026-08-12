# P2-11 reference Jenkins image -- pre-bakes the plugins and OS tools the
# demo pipeline needs (git for cloning, openssl for real HMAC-SHA256
# signature verification matching scripts/webhook-receiver-example.py's
# own logic, curl for reporting check runs) so container restarts don't
# pay a plugin-install/apt-install cost every time.

FROM docker.io/jenkins/jenkins:lts-jdk17

USER root
RUN apt-get update \
    && apt-get install -y --no-install-recommends git curl openssl ca-certificates \
    && rm -rf /var/lib/apt/lists/*
USER jenkins

ENV JAVA_OPTS="-Djenkins.install.runSetupWizard=false"

COPY plugins.txt /usr/share/jenkins/ref/plugins.txt
RUN jenkins-plugin-cli --plugin-file /usr/share/jenkins/ref/plugins.txt

# Dev-mode only -- see the script's own doc for why disabling security is
# an acceptable, documented choice on this throwaway demo stand.
COPY disable-security.groovy /usr/share/jenkins/ref/init.groovy.d/disable-security.groovy
COPY configure-url.groovy /usr/share/jenkins/ref/init.groovy.d/configure-url.groovy
