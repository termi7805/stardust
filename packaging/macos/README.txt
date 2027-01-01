Stardust for macOS: test version, not signed

- It is not signed by Apple, so macOS blocks it when you open it. Allow it in System Settings > Privacy & Security.
- It has not been tried on a real Mac yet. To check that the sandbox of the agents works here, run "/Applications/Stardust.app/Contents/MacOS/stardustd" sandbox-check.
- To update: quit Stardust, run "/Applications/Stardust.app/Contents/MacOS/stardust" shutdown and replace the application.
- Your sessions, settings and accounts are in ~/Library/Application Support/stardust. Updating or deleting the application does not touch them.

Español: versión de prueba, sin firmar

- No lleva la firma de Apple: al abrirla, macOS la bloquea. Se permite en Ajustes del Sistema > Privacidad y seguridad.
- Aún no se ha probado en un Mac real. Para comprobar que la jaula de los agentes funciona aquí, ejecuta "/Applications/Stardust.app/Contents/MacOS/stardustd" sandbox-check.
- Para actualizar: sal de Stardust, ejecuta "/Applications/Stardust.app/Contents/MacOS/stardust" shutdown y sustituye la aplicación.
- Tus sesiones, ajustes y cuentas están en ~/Library/Application Support/stardust. Actualizar o borrar la aplicación no los toca.
