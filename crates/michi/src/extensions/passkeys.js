// WebKit's WPE build has no passkeys, so pages see no `navigator.credentials`.
// An extension that keeps passkeys, such as a password manager, wraps these
// stand-ins and answers with its own; without one, they say none is there.
if (!navigator.credentials && window.isSecureContext) (() => {
  const illegal = () => { throw new TypeError("Illegal constructor"); };
  const bytes = (text) => {
    text = String(text).replace(/-/g, "+").replace(/_/g, "/");
    text += "===".slice((text.length + 3) % 4);
    const binary = atob(text);
    const out = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i++) out[i] = binary.charCodeAt(i);
    return out.buffer;
  };
  const ids = (list) => (list || []).map(c => ({ ...c, id: bytes(c.id) }));
  class Credential { constructor() { illegal(); } }
  class PublicKeyCredential extends Credential {
    static isConditionalMediationAvailable() { return Promise.resolve(false); }
    static isUserVerifyingPlatformAuthenticatorAvailable() { return Promise.resolve(false); }
    // Sites ask this before offering passkeys. The extension replaces the two
    // checks above, not this one, so it answers from them.
    static async getClientCapabilities() {
      const ask = async (check) => { try { return !!(await check.call(PublicKeyCredential)); } catch { return false; } };
      const conditional = await ask(PublicKeyCredential.isConditionalMediationAvailable);
      const platform = await ask(PublicKeyCredential.isUserVerifyingPlatformAuthenticatorAvailable);
      return {
        conditionalCreate: conditional,
        conditionalGet: conditional,
        hybridTransport: false,
        passkeyPlatformAuthenticator: platform,
        userVerifyingPlatformAuthenticator: platform,
        relatedOrigins: false,
        signalAllAcceptedCredentials: false,
        signalCurrentUserDetails: false,
        signalUnknownCredential: false,
      };
    }
    static parseCreationOptionsFromJSON(o) {
      return { ...o, challenge: bytes(o.challenge), user: { ...o.user, id: bytes(o.user.id) }, excludeCredentials: ids(o.excludeCredentials) };
    }
    static parseRequestOptionsFromJSON(o) {
      return { ...o, challenge: bytes(o.challenge), allowCredentials: ids(o.allowCredentials) };
    }
  }
  class AuthenticatorResponse { constructor() { illegal(); } }
  class AuthenticatorAttestationResponse extends AuthenticatorResponse {}
  class AuthenticatorAssertionResponse extends AuthenticatorResponse {}
  class CredentialsContainer { constructor() { illegal(); } }
  const none = () => Promise.reject(new DOMException("The operation either timed out or was not allowed.", "NotAllowedError"));
  const container = Object.create(CredentialsContainer.prototype);
  Object.assign(container, {
    get: none,
    create: none,
    store: () => Promise.reject(new DOMException("Not supported.", "NotSupportedError")),
    preventSilentAccess: () => Promise.resolve(),
  });
  for (const type of [Credential, PublicKeyCredential, AuthenticatorResponse, AuthenticatorAttestationResponse, AuthenticatorAssertionResponse, CredentialsContainer]) {
    Object.defineProperty(window, type.name, { value: type, writable: true, configurable: true });
  }
  Object.defineProperty(Navigator.prototype, "credentials", { get: () => container, enumerable: true, configurable: true });
})();
