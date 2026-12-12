# Weather executable

Weather demo app for Xila WASM runtime.

## Data sources

- Geocoding: `https://geocoding-api.open-meteo.com/v1/search`
- Forecast: `https://api.open-meteo.com/v1/forecast`

## Runtime path

Weather uses `/devices/network/https_client`. On builds that verify server
certificates, the device must trust the certificate authorities for both
Open-Meteo endpoints. The request fails if the device cannot authenticate
either endpoint.

## UX behavior

- Enter a city name and press Refresh (or confirm the field). The first
  geocoding result is used.
- A spinner and status line appear only while loading or after an error.
- **Now:** location, temperature, condition (WMO code in words) and feels-like
  in a card, then humidity (with a bar), wind with compass direction, gusts and
  precipitation tiles, and the coordinates, time zone and elevation.
- **Hourly:** a temperature line chart and a chance-of-rain bar chart for the
  next 24 hours, with the time span and temperature range.
- **Daily:** a 10-day list with weekday, minimum and maximum temperature,
  condition and chance of rain.
- Windows smaller than 560×360 use compact tab titles, two tiles per row,
  shorter charts and shorter daily rows.

## Design decisions

- [0005. Release each Wasm application separately with release-plz and a signed bundle](../../documentation/decisions/0005-per-application-releases.md)
- [0013. Link guests with byte-sized memory pages and a 32 KiB stack](../../documentation/decisions/0013-byte-pages-and-32kib-stack.md)
- [0014. Shrink release guests with a size profile and wasm-opt](../../documentation/decisions/0014-size-profile-and-wasm-opt.md)
- [0018. Apache-2.0 licence with the crate manifest as single source](../../documentation/decisions/0018-apache-2-0-licence-with-manifest-single-source.md)
- [0036. Build released guests with a standard library for size and abort on panic](../../documentation/decisions/0036-standard-library-for-size-and-immediate-abort.md)
