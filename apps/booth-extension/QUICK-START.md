# AssetVault BOOTH extension

Load the unpacked `apps/booth-extension` folder from `chrome://extensions` or `edge://extensions` with Developer mode enabled. Keep AssetVault running locally and refresh the BOOTH product page.

On a BOOTH product detail page:

- If the product is already in AssetVault and has a local asset, **Open local asset in AssetVault** opens its item detail view.
- If the product is not listed, **Add to AssetVault inbox** creates an inbox record only after you click it. This does not download the product.

The extension accepts only HTTPS `booth.pm` product URLs with numeric item IDs. Requests go to known loopback ports and the inbox/open endpoints require a Chrome or Edge extension origin, a loopback peer and host, and the protocol header. The endpoints reject invalid IDs; inbox creation also rejects duplicate BOOTH items. No remote scripts or resources are loaded.
