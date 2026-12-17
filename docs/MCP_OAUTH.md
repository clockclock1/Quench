# MCP sign-in with OAuth

1. In Desktop **Settings → MCP**, add and save the protected HTTP MCP server.
2. On its row, choose **Sign in with OAuth** and finish authorization in the default system browser. The browser redirects back to a one-time callback on this computer. The OAuth button changes to **Disconnect OAuth** after the token exchange.
3. Open a new chat to load the authenticated tools. The app's MCP status also shows whether the server connected and loaded a tool catalog.

Both access and refresh tokens are kept in memory for the current app run. They are not written to settings, exported, or synced. **Disconnect OAuth** stops further use of the local grant; revocation of a provider-side account grant, if needed, is managed with the provider.

Quench supports OAuth authorization code with PKCE S256, protected-resource and authorization-server metadata discovery, and dynamic registration of a public client. If the authorization server does not support dynamic registration, set `oauth_client_id` in this MCP server's raw JSON and save before starting sign-in. This must be a public/native client that permits variable loopback ports (path `/quench/oauth/callback`). A confidential client that requires a client secret is not supported.

Set `"oauth_enabled": true` in raw JSON to require a fresh OAuth sign-in before Quench will initialize that server. HTTP without TLS is restricted to loopback during OAuth; non-OAuth MCP connections retain their existing settings. An address identified in an authorization challenge or OAuth metadata should be verified with the server operator when unfamiliar.
