// vdisplay [width height scale]: a display that is not there, for the stage
// that needs two at different scales and a Mac that has one. It lasts as long
// as this program does, ten minutes at most.
//
// CGVirtualDisplay is Core Graphics' own and undocumented; Chromium's tests
// use it for the same thing. A test tool only: nothing the app ships uses it.
#import <CoreGraphics/CoreGraphics.h>
#import <Foundation/Foundation.h>

@interface CGVirtualDisplayMode : NSObject
- (instancetype)initWithWidth:(unsigned int)w height:(unsigned int)h refreshRate:(double)r;
@end
@interface CGVirtualDisplaySettings : NSObject
@property(retain, nonatomic) NSArray *modes;
@property(nonatomic) unsigned int hiDPI;
@end
@interface CGVirtualDisplayDescriptor : NSObject
@property(retain, nonatomic) dispatch_queue_t queue;
@property(retain, nonatomic) NSString *name;
@property(nonatomic) unsigned int maxPixelsWide, maxPixelsHigh, serialNum, productID, vendorID;
@property(nonatomic) CGSize sizeInMillimeters;
@end
@interface CGVirtualDisplay : NSObject
- (instancetype)initWithDescriptor:(CGVirtualDisplayDescriptor *)d;
- (BOOL)applySettings:(CGVirtualDisplaySettings *)s;
@property(readonly, nonatomic) unsigned int displayID;
@end

int main(int argc, const char *argv[]) {
    @autoreleasepool {
        setvbuf(stdout, NULL, _IOLBF, 0);
        unsigned w = argc > 1 ? atoi(argv[1]) : 1280, h = argc > 2 ? atoi(argv[2]) : 800;
        unsigned scale = argc > 3 ? atoi(argv[3]) : 2;
        Class Descriptor = NSClassFromString(@"CGVirtualDisplayDescriptor");
        Class Display = NSClassFromString(@"CGVirtualDisplay");
        Class Settings = NSClassFromString(@"CGVirtualDisplaySettings");
        Class Mode = NSClassFromString(@"CGVirtualDisplayMode");
        if (!Descriptor || !Display || !Settings || !Mode) { puts("this macOS has no virtual display"); return 2; }

        CGVirtualDisplayDescriptor *d = [[Descriptor alloc] init];
        d.queue = dispatch_get_main_queue();
        d.name = @"spike";
        d.maxPixelsWide = w * scale;
        d.maxPixelsHigh = h * scale;
        d.sizeInMillimeters = CGSizeMake(w * scale * 25.4 / 220, h * scale * 25.4 / 220);
        d.serialNum = 1; d.productID = 0x1234; d.vendorID = 0x3456;
        CGVirtualDisplay *v = [[Display alloc] initWithDescriptor:d];
        if (!v) { puts("the display was refused"); return 3; }
        CGVirtualDisplaySettings *s = [[Settings alloc] init];
        s.hiDPI = scale > 1;
        s.modes = @[ [[Mode alloc] initWithWidth:w height:h refreshRate:60] ];
        printf("settings taken: %d, display %u\n", [v applySettings:s], v.displayID);

        dispatch_after(dispatch_time(DISPATCH_TIME_NOW, 600 * NSEC_PER_SEC), dispatch_get_main_queue(), ^{ exit(0); });
        // Held to the end: the display goes when this does.
        while (v) [[NSRunLoop mainRunLoop] runUntilDate:[NSDate dateWithTimeIntervalSinceNow:1]];
    }
}
