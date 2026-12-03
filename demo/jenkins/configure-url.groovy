// Sets Jenkins' own root URL -- without this, env vars like $BUILD_URL
// are left empty/unset in every pipeline (a real, common Jenkins gotcha,
// not specific to this demo: `JenkinsLocationConfiguration` is normally
// set once, by hand, during any real instance's first setup). The
// Failure Summary Poster (P2-10) links to this URL from an auto-posted
// comment, so it needs to be the address a human reading that comment
// can actually open in a browser -- the demo's own host-published port,
// not an internal container address.
import jenkins.model.JenkinsLocationConfiguration

def location = JenkinsLocationConfiguration.get()
location.setUrl("http://127.0.0.1:8090/")
location.save()
