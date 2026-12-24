# Browser Loader

## Description

The JavaScript module that loads [BrowserCore](./BrowserCore.md#browser-core) into a page or into Node and supplies the platform behind it.

## Loading

- The loader takes the bytes of the module and the host, and answers the two calls of [BrowserCore](./BrowserCore.md#browser-core), one with an attachment and one without.
- An error of the module is thrown with its kind and its message.
- The same loader serves the page and Node, where the browser fixtures and the reader conformance run the core that they check.

## Host

- Randomness comes from the secure source of the platform, asked for in blocks of at most 64 KiB. The clock is the time of the platform in seconds.
- The exchange with the service comes from a dedicated worker. A page that supplies no exchange fails every request to the service.

## Retries

```
backoffStartMs: 250
backoffCapMs: 1000
attempts: 3
level: The three retry values are author defaults for a page, which reports a failed request to the owner instead of waiting on it.
```

## Build

The module is built from the client core for the WebAssembly target and delivered beside the page as one file.
