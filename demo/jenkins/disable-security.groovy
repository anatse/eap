// Demo/dev-mode only -- disables Jenkins auth and CSRF crumbs so
// scripts/setup-jenkins-demo.sh can provision credentials and a job over
// plain HTTP, the same "dev-mode, no real credential" pattern this
// project's own Vault (fixed root token) and Keycloak (pre-exported
// realm) already use in demo/docker-compose.yml. Never a real
// deployment's posture -- see demo/README.md's Jenkins section.
//
// Idempotent: runs on every boot (Jenkins re-executes init.groovy.d on
// startup), safe to apply repeatedly.
import jenkins.model.Jenkins
import hudson.security.csrf.DefaultCrumbIssuer

def instance = Jenkins.get()
instance.disableSecurity()
instance.setCrumbIssuer(null)
instance.save()
