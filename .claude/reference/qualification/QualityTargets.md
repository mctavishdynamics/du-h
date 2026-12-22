# Quality Targets

## Description

The measurable targets for responsiveness, throughput, resources and accessibility, each checked by a recorded run.

## Level

starting default

## Previews

```
originalReadsForWarmGrid: 0
firstVisibleImages: 30
firstVisibleImagesP95Seconds: 1
firstPlayableFrameP95Seconds: 2
rule: Measured on a defined warm route with a 5000-photo folder and a large video, from both clients, with range amplification reported.
```

## Throughput

```
matchedRouteBaselinePercent: 85
rule: Verified goodput in each direction reaches the percentage of the best stable bulk baseline on the same route at matched times.
```

## Resources

- Daemon memory stays within its transfer budget plus a fixed overhead that the first benchmark records.
- Spool and cache disk use stay within their quotas.

## Accessibility

- Every main journey completes by keyboard alone in both clients.
- Both clients meet WCAG 2.2 AA in an audit, and a screen reader run on Linux and in a browser covers browsing, uploading and reading evidence.

## Status

Not measured.
