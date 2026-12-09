#ifndef SAPLING_NATIVE_THEME_H_
#define SAPLING_NATIVE_THEME_H_

#include <stdint.h>

#import <AppKit/AppKit.h>
#import <QuartzCore/QuartzCore.h>

NSFont *SPLResolveFont(int32_t style, double sizePt);
NSColor *SPLResolveColor(int32_t role);
BOOL SPLAppearanceIsDark(NSAppearance *appearance);
CGColorRef SPLFluidHoverFillColor(NSAppearance *appearance);
void SPLApplyDropShadow(CALayer *layer, CGRect bounds, CGFloat cornerRadius,
                        NSAppearance *appearance, CGFloat offsetDown, CGFloat blur,
                        CGFloat darkAlpha, CGFloat lightAlpha);

#endif  // SAPLING_NATIVE_THEME_H_
