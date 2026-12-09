#import "theme.h"

NSFont *SPLResolveFont(int32_t style, double sizePt) {
  CGFloat sz = sizePt > 0 ? (CGFloat)sizePt : 13.0;
  switch (style) {
    case 1:
      return [NSFont systemFontOfSize:sz weight:NSFontWeightMedium];
    case 2:
      return [NSFont systemFontOfSize:sz weight:NSFontWeightSemibold];
    case 3:
      return [NSFont boldSystemFontOfSize:sz];
    case 4:
      return [NSFont monospacedDigitSystemFontOfSize:sz weight:NSFontWeightRegular];
    default:
      return [NSFont systemFontOfSize:sz weight:NSFontWeightRegular];
  }
}

NSColor *SPLResolveColor(int32_t role) {
  switch (role) {
    case 1:
      return [NSColor secondaryLabelColor];
    case 2:
      return [NSColor tertiaryLabelColor];
    case 3:
      return [NSColor controlAccentColor];
    case 4:
      return [NSColor systemRedColor];
    default:
      return [NSColor labelColor];
  }
}

BOOL SPLAppearanceIsDark(NSAppearance *appearance) {
  NSAppearance *target = appearance != nil ? appearance : NSApp.effectiveAppearance;
  NSAppearanceName match = [target
      bestMatchFromAppearancesWithNames:@[ NSAppearanceNameAqua, NSAppearanceNameDarkAqua ]];
  return [match isEqualToString:NSAppearanceNameDarkAqua];
}

CGColorRef SPLFluidHoverFillColor(NSAppearance *appearance) {
  return SPLAppearanceIsDark(appearance) ? [NSColor colorWithWhite:1.0 alpha:0.06].CGColor
                                         : [NSColor colorWithWhite:0.0 alpha:0.04].CGColor;
}

void SPLApplyDropShadow(CALayer *layer, CGRect bounds, CGFloat cornerRadius,
                        NSAppearance *appearance, CGFloat offsetDown, CGFloat blur,
                        CGFloat darkAlpha, CGFloat lightAlpha) {
  if (layer == nil) {
    return;
  }
  BOOL dark = SPLAppearanceIsDark(appearance);
  layer.shadowColor = NSColor.blackColor.CGColor;
  layer.shadowOpacity = (float)(dark ? darkAlpha : lightAlpha);
  layer.shadowRadius = blur;
  // WindowServer always projects negative shadowOffset.height downward regardless of
  // geometryFlipped
  layer.shadowOffset = CGSizeMake(0.0, -offsetDown);
  if (CGRectGetWidth(bounds) > 0.0 && CGRectGetHeight(bounds) > 0.0) {
    CGPathRef path = CGPathCreateWithRoundedRect(bounds, cornerRadius, cornerRadius, NULL);
    layer.shadowPath = path;
    CGPathRelease(path);
  }
}
