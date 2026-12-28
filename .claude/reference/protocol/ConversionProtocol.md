# Conversion Protocol

## Description

The operations through which a client lets the converter of [ServerConversion](../media/ServerConversion.md#server-conversion) work on one version, under [ProtocolConventions](./ProtocolConventions.md#protocol-conventions). The service relays them and reads none of the encrypted parts.

## Operations

```
describeConverter:
  needs: The vault.
  returns: The public key of the converter that runs now. noConverter when the deployment has none, or it does not answer.
startConversion:
  needs: The version and the grant, encrypted for the public key of the converter. The grant names the most lines of the pictures, or 0 for the sound alone.
  returns: The conversion and its encrypted facts: length, width, height and codecs. Of a sound alone the measures are 0. An earlier conversion of the same device ends.
  errors: converterBusy; converterRestarted when the grant is for an earlier key; conversionFailed when the grant does not open the version, or the version has no pictures that move, or no sound where only that was asked for.
readPiece:
  needs: The conversion, the number of the run, the place where the run starts, and the number of the piece.
  returns: The next encrypted piece, an answer that the run is over, or an answer that the piece is not ready, after which the client asks again. A higher run ends the one before.
  errors: notFound when the conversion ended.
endConversion:
  needs: The conversion.
  returns: Nothing. The converter has forgotten the key by then.
```

## Rules

- Each operation needs a device with read, and the later ones the device that started the conversion.
- The ticket with which the converter reads encrypted objects names one version, is never given to a client, and ends with the conversion.
