#import "list_helpers.h"

#include <math.h>
#include <stdio.h>

#import <objc/runtime.h>

#import "motion.h"
#import "sapling_internal.h"

static const void *const kReorderFlagKey = (const void *)&kReorderFlagKey;

static CALayer *CreateDragFloatingLayer(NSView *row, CGFloat scale, BOOL flipped) {
  id snap = SPLSnapshotLayerContents(row);
  CALayer *floating = [CALayer layer];
  floating.contents = snap;
  floating.contentsScale = scale;
  floating.geometryFlipped = flipped;
  floating.frame = row.frame;
  floating.zPosition = 120.0;
  floating.cornerCurve = kCACornerCurveContinuous;
  floating.cornerRadius = 8.0;
  floating.shadowColor = NSColor.blackColor.CGColor;
  floating.shadowOpacity = 0.24F;
  floating.shadowRadius = 10.0;
  floating.shadowOffset = CGSizeMake(0.0, -4.0);
  return floating;
}

static void AnimateDragLanding(CALayer *floating, NSRect targetFrame, void (^completion)(void)) {
  [CATransaction begin];
  [CATransaction setCompletionBlock:completion];
  SPLAnimateLayerFrame(floating, targetFrame, kSaplingMotionModerateExit, 0.0, YES,
                       @"saplingDragLand");
  SPLAnimateLayerTransform(floating, CATransform3DIdentity, kSaplingMotionModerateExit, 0.0, YES,
                           @"saplingDragScale");
  CABasicAnimation *sh = [CABasicAnimation animationWithKeyPath:@"shadowOpacity"];
  sh.fromValue = @(floating.shadowOpacity);
  sh.toValue = @0.0;
  sh.duration = kSaplingMotionModerateExit;
  sh.timingFunction = SPLEaseExit();
  [floating addAnimation:sh forKey:@"saplingDragShadow"];
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  floating.shadowOpacity = 0.0F;
  [CATransaction commit];
  [CATransaction commit];
}

@implementation SaplingReorderController
- (instancetype)initWithHostView:(NSView *)hostView {
  self = [super init];
  if (self != nil) {
    _hostView = hostView;
    _dragFromIndex = -1;
    _dragToIndex = -1;
  }
  return self;
}

- (void)setReorderHandler:(uint64_t)reorderHandler {
  _reorderHandler = reorderHandler;
  if (self.hostView != nil) {
    objc_setAssociatedObject(self.hostView, kReorderFlagKey, reorderHandler != 0 ? @YES : nil,
                             OBJC_ASSOCIATION_RETAIN_NONATOMIC);
  }
}

- (void)resetImmediateWithRows:(id<NSFastEnumeration>)rows {
  self.dragToken++;
  if (self.floatingLayer != nil) {
    [self.floatingLayer removeFromSuperlayer];
    self.floatingLayer = nil;
  }
  if (self.hasAppliedRowVisuals) {
    for (NSView *row in rows) {
      row.alphaValue = 1.0;
      if (row.layer != nil) {
        [row.layer removeAnimationForKey:@"saplingReorderShift"];
        [CATransaction begin];
        [CATransaction setDisableActions:YES];
        row.layer.transform = CATransform3DIdentity;
        [CATransaction commit];
      }
    }
    self.hasAppliedRowVisuals = NO;
  }
  self.dragFromIndex = -1;
  self.dragToIndex = -1;
  self.dragging = NO;
  self.slotOffsets = nil;
}

- (void)beginAtPoint:(NSPoint)pt rowIndex:(NSInteger)rowIndex {
  self.dragFromIndex = rowIndex;
  self.dragToIndex = rowIndex;
  self.dragStartY = pt.y;
  self.dragging = NO;
}

- (void)updateDragAtPoint:(NSPoint)pt
                     rows:(NSArray<NSView *> *)rows
                     minY:(CGFloat)minY
                     maxY:(CGFloat)maxY
                  strideY:(CGFloat)strideY
                  flipped:(BOOL)flipped
                hoverHide:(CALayer *)fluidHoverLayer {
  NSView *host = self.hostView;
  NSInteger count = (NSInteger)rows.count;
  if (host == nil || self.dragFromIndex < 0 || self.dragFromIndex >= count) {
    return;
  }
  if (!self.dragging && fabs(pt.y - self.dragStartY) > 4.0) {
    self.dragging = YES;
    self.hasAppliedRowVisuals = YES;
    host.wantsLayer = YES;
    if (fluidHoverLayer != nil) {
      [CATransaction begin];
      [CATransaction setDisableActions:YES];
      fluidHoverLayer.opacity = 0.0F;
      [CATransaction commit];
    }
    NSView *dragRow = rows[(NSUInteger)self.dragFromIndex];
    self.dragGrabOffsetY = pt.y - NSMinY(dragRow.frame);
    self.dragRowHeight = NSHeight(dragRow.frame);
    CGFloat backing = host.window.backingScaleFactor;
    CGFloat scale = backing > 0.0 ? backing : 2.0;
    CALayer *floating = CreateDragFloatingLayer(dragRow, scale, [host.layer contentsAreFlipped]);
    [host.layer addSublayer:floating];
    self.floatingLayer = floating;
    if (!SPLReduceMotion()) {
      SPLAnimateLayerTransform(floating, CATransform3DMakeScale(1.015, 1.015, 1.0),
                               kSaplingMotionFast, 0.0, NO, @"saplingDragScale");
    }
    dragRow.alphaValue = 0.0;
    self.slotOffsets = [NSMutableArray arrayWithCapacity:(NSUInteger)count];
    for (NSInteger i = 0; i < count; i++) {
      [self.slotOffsets addObject:@0];
    }
  }
  if (!self.dragging || self.floatingLayer == nil) {
    return;
  }

  CGFloat targetY = SPLClamp(pt.y - self.dragGrabOffsetY, minY, maxY);
  [CATransaction begin];
  [CATransaction setDisableActions:YES];
  self.floatingLayer.position = CGPointMake(NSMidX(rows[(NSUInteger)self.dragFromIndex].frame),
                                            targetY + (self.dragRowHeight * 0.5));
  [CATransaction commit];

  CGFloat dragCenterY = targetY + (self.dragRowHeight * 0.5);
  NSInteger slot = 0;
  for (NSInteger i = 0; i < count; i++) {
    CGFloat midY = NSMidY(rows[(NSUInteger)i].frame);
    BOOL past = flipped ? (dragCenterY > midY) : (dragCenterY < midY);
    if (past) {
      slot = i + 1;
    }
  }
  NSInteger toIdx = slot > self.dragFromIndex ? slot - 1 : slot;
  if (toIdx < 0) {
    toIdx = 0;
  }
  if (toIdx >= count) {
    toIdx = count - 1;
  }
  self.dragToIndex = toIdx;

  CGFloat stride = strideY > 0.0 ? strideY : self.dragRowHeight;
  for (NSInteger i = 0; i < count; i++) {
    if (i == self.dragFromIndex) {
      continue;
    }
    NSInteger offset = 0;
    if (toIdx > self.dragFromIndex && i > self.dragFromIndex && i <= toIdx) {
      offset = -1;
    } else if (toIdx < self.dragFromIndex && i >= toIdx && i < self.dragFromIndex) {
      offset = 1;
    }
    if (offset != self.slotOffsets[(NSUInteger)i].integerValue) {
      self.slotOffsets[(NSUInteger)i] = @(offset);
      NSView *row = rows[(NSUInteger)i];
      row.wantsLayer = YES;
      CGFloat dy = (CGFloat)offset * (flipped ? stride : -stride);
      CATransform3D toT =
          (offset == 0) ? CATransform3DIdentity : CATransform3DMakeTranslation(0.0, dy, 0.0);
      SPLAnimateLayerTransform(row.layer, toT, kSaplingMotionModerate, 0.0, NO,
                               @"saplingReorderShift");
    }
  }
}

- (void)endDragWithRows:(NSArray<NSView *> *)rows
          resetIterable:(id<NSFastEnumeration>)resetIterable
                  event:(NSEvent *)event
       dispatchFallback:(BOOL)dispatchFallback {
  NSInteger fromIdx = self.dragFromIndex;
  NSInteger toIdx = self.dragToIndex;
  BOOL wasDragging = self.dragging;
  self.dragging = NO;

  if (wasDragging && self.floatingLayer != nil && fromIdx >= 0 && fromIdx < (NSInteger)rows.count) {
    NSInteger landIdx = (toIdx >= 0 && toIdx < (NSInteger)rows.count) ? toIdx : fromIdx;
    NSRect targetFrame = rows[(NSUInteger)landIdx].frame;
    CALayer *floating = self.floatingLayer;
    uint64_t token = ++self.dragToken;
    self.dragFromIndex = -1;
    self.dragToIndex = -1;
    self.slotOffsets = nil;
    if (SPLReduceMotion()) {
      [self resetImmediateWithRows:resetIterable];
      if (fromIdx != toIdx) {
        char buf[64];
        snprintf(buf, sizeof(buf), "%ld\t%ld", (long)fromIdx, (long)toIdx);
        SPLPostEvent(self.reorderHandler, buf);
      }
      return;
    }
    __weak SaplingReorderController *weakSelf = self;
    AnimateDragLanding(floating, targetFrame, ^{
      SaplingReorderController *strongSelf = weakSelf;
      if (strongSelf == nil || strongSelf.dragToken != token) {
        return;
      }
      [strongSelf resetImmediateWithRows:resetIterable];
      if (fromIdx != toIdx) {
        char buf[64];
        snprintf(buf, sizeof(buf), "%ld\t%ld", (long)fromIdx, (long)toIdx);
        SPLPostEvent(strongSelf.reorderHandler, buf);
      }
    });
    return;
  }

  [self resetImmediateWithRows:resetIterable];
  if (dispatchFallback) {
    SPLDispatchRowClick(rows, fromIdx, event);
  }
}
@end

BOOL SPLViewParentHandlesReorder(NSView *view) {
  NSView *parent = view != nil ? view.superview : nil;
  if (parent == nil) {
    return NO;
  }
  return [objc_getAssociatedObject(parent, kReorderFlagKey) boolValue];
}
